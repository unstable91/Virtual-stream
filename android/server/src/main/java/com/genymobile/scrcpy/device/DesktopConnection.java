package com.genymobile.scrcpy.device;

import com.genymobile.scrcpy.control.ControlChannel;
import com.genymobile.scrcpy.util.IO;
import com.genymobile.scrcpy.util.StringUtils;

import android.net.LocalServerSocket;
import android.net.LocalSocket;
import android.net.LocalSocketAddress;
import android.os.ParcelFileDescriptor;

import java.io.Closeable;
import java.io.FileDescriptor;
import java.io.IOException;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.charset.StandardCharsets;

public final class DesktopConnection implements Closeable {

    private static final int DEVICE_NAME_FIELD_LENGTH = 64;

    // UnstableVS: own socket namespace so a concurrently running upstream scrcpy never collides
    private static final String SOCKET_NAME_PREFIX = "uvs";

    private static final int SEND_TIMEOUT_MS = 10000;
    private static final int TCP_ACCEPT_TIMEOUT_MS = 15000;
    // DSCP AF41 (0x88 = WMM AC_VI Video) so Android Wi-Fi drivers prioritize video frames over bulk traffic
    private static final int DSCP_VIDEO = 0x88;
    // DSCP EF (0xB8 = WMM AC_VO Voice) for ultra-low-latency audio and touch/key control
    private static final int DSCP_INTERACTIVE = 0xB8;

    private final LocalSocket videoSocket;
    private final Socket videoTcpSocket;
    @SuppressWarnings("unused")
    private final ParcelFileDescriptor videoPfd;
    private final FileDescriptor videoFd;

    private final LocalSocket audioSocket;
    private final Socket audioTcpSocket;
    @SuppressWarnings("unused")
    private final ParcelFileDescriptor audioPfd;
    private final FileDescriptor audioFd;

    private final LocalSocket controlSocket;
    private final Socket controlTcpSocket;
    private final ControlChannel controlChannel;

    private DesktopConnection(LocalSocket videoSocket, LocalSocket audioSocket, LocalSocket controlSocket) throws IOException {
        this.videoSocket = videoSocket;
        this.videoTcpSocket = null;
        this.videoPfd = null;
        this.audioSocket = audioSocket;
        this.audioTcpSocket = null;
        this.audioPfd = null;
        this.controlSocket = controlSocket;
        this.controlTcpSocket = null;

        videoFd = videoSocket != null ? videoSocket.getFileDescriptor() : null;
        audioFd = audioSocket != null ? audioSocket.getFileDescriptor() : null;
        controlChannel = controlSocket != null ? new ControlChannel(controlSocket) : null;
    }

    private DesktopConnection(Socket videoTcpSocket, Socket audioTcpSocket, Socket controlTcpSocket) throws IOException {
        this.videoSocket = null;
        this.videoTcpSocket = videoTcpSocket;
        this.videoPfd = videoTcpSocket != null ? ParcelFileDescriptor.fromSocket(videoTcpSocket) : null;
        this.videoFd = this.videoPfd != null ? this.videoPfd.getFileDescriptor() : null;

        this.audioSocket = null;
        this.audioTcpSocket = audioTcpSocket;
        this.audioPfd = audioTcpSocket != null ? ParcelFileDescriptor.fromSocket(audioTcpSocket) : null;
        this.audioFd = this.audioPfd != null ? this.audioPfd.getFileDescriptor() : null;

        this.controlSocket = null;
        this.controlTcpSocket = controlTcpSocket;
        this.controlChannel = controlTcpSocket != null
                ? new ControlChannel(controlTcpSocket.getInputStream(), controlTcpSocket.getOutputStream())
                : null;
    }

    private static LocalSocket connect(String abstractName) throws IOException {
        LocalSocket localSocket = new LocalSocket();
        localSocket.connect(new LocalSocketAddress(abstractName));
        return localSocket;
    }

    private static String getSocketName(int scid) {
        if (scid == -1) {
            // If no SCID is set, use "uvs" to simplify using the server alone
            return SOCKET_NAME_PREFIX;
        }

        return SOCKET_NAME_PREFIX + String.format("_%08x", scid);
    }

    public static DesktopConnection open(int scid, boolean tunnelForward, boolean video, boolean audio, boolean control, boolean sendDummyByte)
            throws IOException {
        String socketName = getSocketName(scid);

        LocalSocket videoSocket = null;
        LocalSocket audioSocket = null;
        LocalSocket controlSocket = null;
        try {
            if (tunnelForward) {
                try (LocalServerSocket localServerSocket = new LocalServerSocket(socketName)) {
                    if (video) {
                        videoSocket = localServerSocket.accept();
                        if (sendDummyByte) {
                            // send one byte so the client may read() to detect a connection error
                            videoSocket.getOutputStream().write(0);
                            sendDummyByte = false;
                        }
                    }
                    if (audio) {
                        audioSocket = localServerSocket.accept();
                        if (sendDummyByte) {
                            // send one byte so the client may read() to detect a connection error
                            audioSocket.getOutputStream().write(0);
                            sendDummyByte = false;
                        }
                    }
                    if (control) {
                        controlSocket = localServerSocket.accept();
                        if (sendDummyByte) {
                            // send one byte so the client may read() to detect a connection error
                            controlSocket.getOutputStream().write(0);
                            sendDummyByte = false;
                        }
                    }
                }
            } else {
                if (video) {
                    videoSocket = connect(socketName);
                }
                if (audio) {
                    audioSocket = connect(socketName);
                }
                if (control) {
                    controlSocket = connect(socketName);
                }
            }

            // setSoTimeout() sets both SO_RCVTIMEO and SO_SNDTIMEO (only SO_SNDTIMEO matters, nothing is read from these sockets)
            if (videoSocket != null) {
                videoSocket.setSoTimeout(SEND_TIMEOUT_MS);
            }
            if (audioSocket != null) {
                audioSocket.setSoTimeout(SEND_TIMEOUT_MS);
            }
        } catch (IOException | RuntimeException e) {
            if (videoSocket != null) {
                videoSocket.close();
            }
            if (audioSocket != null) {
                audioSocket.close();
            }
            if (controlSocket != null) {
                controlSocket.close();
            }
            throw e;
        }

        return new DesktopConnection(videoSocket, audioSocket, controlSocket);
    }

    private static void tuneTcpSocket(Socket socket, int trafficClass, int sendBufBytes, boolean setTimeout) throws IOException {
        socket.setTcpNoDelay(true);
        try {
            socket.setTrafficClass(trafficClass);
        } catch (IOException | IllegalArgumentException ignored) {
            // Optional QoS marking; ignore if disallowed by kernel policy
        }
        try {
            socket.setSendBufferSize(sendBufBytes);
        } catch (IOException ignored) {
            // Best-effort buffer sizing
        }
        if (setTimeout) {
            socket.setSoTimeout(SEND_TIMEOUT_MS);
        }
    }

    public static DesktopConnection openTcp(int tcpPort, boolean video, boolean audio, boolean control, boolean sendDummyByte)
            throws IOException {
        Socket videoTcp = null;
        Socket audioTcp = null;
        Socket controlTcp = null;
        try {
            try (ServerSocket serverSocket = new ServerSocket()) {
                serverSocket.setReuseAddress(true);
                serverSocket.setSoTimeout(TCP_ACCEPT_TIMEOUT_MS);
                serverSocket.bind(new InetSocketAddress(tcpPort));

                if (video) {
                    videoTcp = serverSocket.accept();
                    tuneTcpSocket(videoTcp, DSCP_VIDEO, 256 * 1024, true);
                    if (sendDummyByte) {
                        videoTcp.getOutputStream().write(0);
                        sendDummyByte = false;
                    }
                }
                if (audio) {
                    audioTcp = serverSocket.accept();
                    tuneTcpSocket(audioTcp, DSCP_INTERACTIVE, 64 * 1024, true);
                    if (sendDummyByte) {
                        audioTcp.getOutputStream().write(0);
                        sendDummyByte = false;
                    }
                }
                if (control) {
                    controlTcp = serverSocket.accept();
                    tuneTcpSocket(controlTcp, DSCP_INTERACTIVE, 64 * 1024, false);
                    if (sendDummyByte) {
                        controlTcp.getOutputStream().write(0);
                        sendDummyByte = false;
                    }
                }
            }
        } catch (IOException | RuntimeException e) {
            if (videoTcp != null) {
                videoTcp.close();
            }
            if (audioTcp != null) {
                audioTcp.close();
            }
            if (controlTcp != null) {
                controlTcp.close();
            }
            throw e;
        }
        return new DesktopConnection(videoTcp, audioTcp, controlTcp);
    }

    private FileDescriptor getFirstFileDescriptor() {
        if (videoFd != null) {
            return videoFd;
        }
        if (audioFd != null) {
            return audioFd;
        }
        if (controlSocket != null) {
            return controlSocket.getFileDescriptor();
        }
        if (controlTcpSocket != null) {
            return ParcelFileDescriptor.fromSocket(controlTcpSocket).getFileDescriptor();
        }
        return null;
    }

    public void shutdown() throws IOException {
        if (videoSocket != null) {
            videoSocket.shutdownInput();
            videoSocket.shutdownOutput();
        }
        if (videoTcpSocket != null) {
            try {
                videoTcpSocket.shutdownInput();
                videoTcpSocket.shutdownOutput();
            } catch (IOException ignored) {
                // Already closed
            }
        }
        if (audioSocket != null) {
            audioSocket.shutdownInput();
            audioSocket.shutdownOutput();
        }
        if (audioTcpSocket != null) {
            try {
                audioTcpSocket.shutdownInput();
                audioTcpSocket.shutdownOutput();
            } catch (IOException ignored) {
                // Already closed
            }
        }
        if (controlSocket != null) {
            controlSocket.shutdownInput();
            controlSocket.shutdownOutput();
        }
        if (controlTcpSocket != null) {
            try {
                controlTcpSocket.shutdownInput();
                controlTcpSocket.shutdownOutput();
            } catch (IOException ignored) {
                // Already closed
            }
        }
    }

    public void close() throws IOException {
        if (videoSocket != null) {
            videoSocket.close();
        }
        if (videoTcpSocket != null) {
            videoTcpSocket.close();
        }
        if (audioSocket != null) {
            audioSocket.close();
        }
        if (audioTcpSocket != null) {
            audioTcpSocket.close();
        }
        if (controlSocket != null) {
            controlSocket.close();
        }
        if (controlTcpSocket != null) {
            controlTcpSocket.close();
        }
    }

    public void sendDeviceMeta(String deviceName) throws IOException {
        byte[] buffer = new byte[DEVICE_NAME_FIELD_LENGTH];

        byte[] deviceNameBytes = deviceName.getBytes(StandardCharsets.UTF_8);
        int len = StringUtils.getUtf8TruncationIndex(deviceNameBytes, DEVICE_NAME_FIELD_LENGTH - 1);
        System.arraycopy(deviceNameBytes, 0, buffer, 0, len);
        // byte[] are always 0-initialized in java, no need to set '\0' explicitly

        FileDescriptor fd = getFirstFileDescriptor();
        IO.writeFully(fd, buffer, 0, buffer.length);
    }

    public FileDescriptor getVideoFd() {
        return videoFd;
    }

    public FileDescriptor getAudioFd() {
        return audioFd;
    }

    public ControlChannel getControlChannel() {
        return controlChannel;
    }
}
