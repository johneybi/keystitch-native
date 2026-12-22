//! Bounded clipboard frames on a reliable TLS stream. No clipboard data shares
//! the latency-sensitive input transport.
use sha2::{Digest, Sha256};
use std::{io, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::timeout,
};

const MAGIC: [u8; 4] = *b"KSC1";
const MAX_TEXT: usize = 16 * 1024 * 1024;
const MAX_IMAGE: usize = 64 * 1024 * 1024;
const MAX_DIMENSION: u32 = 16384;
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Content {
    Text(String),
    Image {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
}
impl Content {
    pub(super) fn valid(&self) -> bool {
        match self {
            Self::Text(text) => text.len() <= MAX_TEXT,
            Self::Image {
                width,
                height,
                rgba,
            } => image_length(*width, *height) == Some(rgba.len()),
        }
    }
    pub(super) fn digest(&self) -> [u8; 32] {
        let mut hash = Sha256::new();
        match self {
            Self::Text(text) => {
                hash.update([1]);
                hash.update(text.as_bytes());
            }
            Self::Image {
                width,
                height,
                rgba,
            } => {
                hash.update([2]);
                hash.update(width.to_be_bytes());
                hash.update(height.to_be_bytes());
                hash.update(rgba);
            }
        }
        hash.finalize().into()
    }
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Text(text) => text.len(),
            Self::Image { rgba, .. } => rgba.len(),
        }
    }
}
fn image_length(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 || width > MAX_DIMENSION || height > MAX_DIMENSION {
        return None;
    }
    let len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    (len <= MAX_IMAGE).then_some(len)
}
fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid clipboard frame")
}
fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "clipboard transfer timed out")
}

pub(super) async fn write(
    writer: &mut (impl AsyncWrite + Unpin),
    content: &Content,
) -> io::Result<()> {
    if !content.valid() {
        return Err(invalid());
    }
    let (kind, width, height, payload) = match content {
        Content::Text(text) => (1, 0, 0, text.as_bytes()),
        Content::Image {
            width,
            height,
            rgba,
        } => (2, *width, *height, rgba.as_slice()),
    };
    let mut header = [0; 17];
    header[..4].copy_from_slice(&MAGIC);
    header[4] = kind;
    header[5..9].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    header[9..13].copy_from_slice(&width.to_be_bytes());
    header[13..17].copy_from_slice(&height.to_be_bytes());
    timeout(TRANSFER_TIMEOUT, async {
        writer.write_all(&header).await?;
        writer.write_all(payload).await?;
        writer.flush().await
    })
    .await
    .map_err(|_| timed_out())?
}

/// Idle connections can wait indefinitely, but a partly received frame cannot.
pub(super) async fn read(
    reader: &mut (impl AsyncRead + Unpin),
    revision: &std::sync::atomic::AtomicU64,
) -> io::Result<(Content, u64)> {
    let mut header = [0; 17];
    header[0] = reader.read_u8().await?;
    let observed = revision.load(std::sync::atomic::Ordering::Acquire);
    timeout(TRANSFER_TIMEOUT, async {
        reader.read_exact(&mut header[1..]).await?;
        if header[..4] != MAGIC {
            return Err(invalid());
        }
        let len = u32::from_be_bytes(header[5..9].try_into().unwrap()) as usize;
        let width = u32::from_be_bytes(header[9..13].try_into().unwrap());
        let height = u32::from_be_bytes(header[13..17].try_into().unwrap());
        match header[4] {
            1 if width == 0 && height == 0 && len <= MAX_TEXT => {}
            2 if image_length(width, height) == Some(len) => {}
            _ => return Err(invalid()),
        }
        let mut payload = vec![0; len];
        reader.read_exact(&mut payload).await?;
        let content = if header[4] == 1 {
            Content::Text(String::from_utf8(payload).map_err(|_| invalid())?)
        } else {
            Content::Image {
                width,
                height,
                rgba: payload,
            }
        };
        Ok((content, observed))
    })
    .await
    .map_err(|_| timed_out())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    #[tokio::test]
    async fn exact_unicode_and_rgba_roundtrip_and_size_rejection() {
        let (mut a, mut b) = tokio::io::duplex(64);
        let revision = AtomicU64::new(42);
        for content in [
            Content::Text("가나abc\n🖱".into()),
            Content::Image {
                width: 2,
                height: 1,
                rgba: vec![0, 1, 2, 255, 5, 6, 7, 8],
            },
        ] {
            let (sent, received) = tokio::join!(write(&mut a, &content), read(&mut b, &revision));
            sent.unwrap();
            assert_eq!(received.unwrap(), (content, 42));
        }
        let mut oversized = [0; 17];
        oversized[..4].copy_from_slice(&MAGIC);
        oversized[4] = 1;
        oversized[5..9].copy_from_slice(&u32::MAX.to_be_bytes());
        a.write_all(&oversized).await.unwrap();
        assert_eq!(
            read(&mut b, &revision).await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
