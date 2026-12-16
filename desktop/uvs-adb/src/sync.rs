//! ADB `sync:` file push implementation (`SEND` / `DATA` / `DONE` / `OKAY`).

use std::time::{SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::AdbError;

const SYNC_DATA_MAX: usize = 64 * 1024;

/// Encode a `SEND` header (`b"SEND"`, `u32 LE len`, `"{path},{mode}"`).
pub fn encode_send_header(remote_path: &str, mode: u32) -> Vec<u8> {
    let spec = format!("{remote_path},{mode}");
    let mut out = Vec::with_capacity(8 + spec.len());
    out.extend_from_slice(b"SEND");
    out.extend_from_slice(&(spec.len() as u32).to_le_bytes());
    out.extend_from_slice(spec.as_bytes());
    out
}

/// Encode one `DATA` chunk (`b"DATA"`, `u32 LE len`, `chunk`).
pub fn encode_data_chunk(chunk: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + chunk.len());
    out.extend_from_slice(b"DATA");
    out.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
    out.extend_from_slice(chunk);
    out
}

/// Encode a `DONE` packet (`b"DONE"`, `u32 LE mtime`).
pub fn encode_done(mtime_secs: u32) -> [u8; 8] {
    let mut out = [0u8; 8];
    out[0..4].copy_from_slice(b"DONE");
    out[4..8].copy_from_slice(&mtime_secs.to_le_bytes());
    out
}

pub async fn send_file(
    stream: &mut TcpStream,
    remote_path: &str,
    mode: u32,
    data: &[u8],
) -> Result<(), AdbError> {
    stream
        .write_all(&encode_send_header(remote_path, mode))
        .await?;

    for chunk in data.chunks(SYNC_DATA_MAX) {
        let mut hdr = [0u8; 8];
        hdr[0..4].copy_from_slice(b"DATA");
        hdr[4..8].copy_from_slice(&(chunk.len() as u32).to_le_bytes());
        stream.write_all(&hdr).await?;
        stream.write_all(chunk).await?;
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0);
    stream.write_all(&encode_done(now)).await?;
    stream.flush().await?;

    let mut resp = [0u8; 8];
    stream.read_exact(&mut resp).await?;
    match &resp[0..4] {
        b"OKAY" => Ok(()),
        b"FAIL" => {
            let len = u32::from_le_bytes(resp[4..8].try_into().unwrap()) as usize;
            let mut msg = vec![0u8; len];
            if len > 0 {
                stream.read_exact(&mut msg).await?;
            }
            Err(AdbError::DaemonFail(
                String::from_utf8_lossy(&msg).into_owned(),
            ))
        }
        other => Err(AdbError::Protocol(format!(
            "unexpected sync response: {:?}",
            String::from_utf8_lossy(other)
        ))),
    }
}
