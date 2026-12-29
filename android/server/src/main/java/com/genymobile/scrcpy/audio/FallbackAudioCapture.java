package com.genymobile.scrcpy.audio;

import com.genymobile.scrcpy.util.Ln;

import android.media.MediaCodec;

import java.nio.ByteBuffer;

/**
 * UnstableVS: prefers Android 13+ {@link AudioPlaybackCapture} (AudioPolicy ROUTE_FLAG_LOOP_BACK,
 * which silences the phone speaker and routes all media/game/app audio cleanly to the PC even on
 * Android 14-16 OEM ROMs where REMOTE_SUBMIX leaks to the speaker), falling back transparently to
 * {@link AudioDirectCapture} on Android 11-12 or if AudioPolicy registration is denied.
 */
public final class FallbackAudioCapture implements AudioCapture {

    private final AudioCapture primary;
    private final AudioCapture fallback;
    private AudioCapture active;

    public FallbackAudioCapture(AudioCapture primary, AudioCapture fallback) {
        this.primary = primary;
        this.fallback = fallback;
    }

    @Override
    public void checkCompatibility() throws AudioCaptureException {
        try {
            primary.checkCompatibility();
            return;
        } catch (AudioCaptureException ignored) {
            // Fall through to check fallback compatibility
        }
        fallback.checkCompatibility();
    }

    @Override
    public void start() throws AudioCaptureException {
        try {
            primary.checkCompatibility();
            primary.start();
            active = primary;
            Ln.i("Audio capture started via AudioPolicy playback loopback (device speaker muted)");
            return;
        } catch (AudioCaptureException e) {
            Ln.w("AudioPolicy playback capture unavailable, falling back to REMOTE_SUBMIX output capture");
            primary.stop();
        }
        fallback.checkCompatibility();
        fallback.start();
        active = fallback;
    }

    @Override
    public void stop() {
        if (active != null) {
            active.stop();
            active = null;
        }
    }

    @Override
    public int read(ByteBuffer outDirectBuffer, MediaCodec.BufferInfo outBufferInfo) {
        return active.read(outDirectBuffer, outBufferInfo);
    }
}
