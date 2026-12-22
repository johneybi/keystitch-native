//! Observe clipboard changes on a dedicated blocking thread. Reading clipboard
//! contents, conversion and ownership never block the input service.
use super::wire::Content;
use std::sync::{
    Arc,
    atomic::{AtomicU64, AtomicUsize},
};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

pub(super) type Update = (Content, u64, CancellationToken);
pub(super) type LocalUpdates = watch::Sender<Option<Arc<Content>>>;

#[cfg(any(windows, target_os = "macos"))]
mod platform {
    use super::*;
    use arboard::{Clipboard, Error, ImageData};
    use std::{borrow::Cow, sync::atomic::Ordering, thread, time::Duration};

    #[cfg(windows)]
    fn sequence() -> u64 {
        unsafe { windows::Win32::System::DataExchange::GetClipboardSequenceNumber() as u64 }
    }
    #[cfg(target_os = "macos")]
    fn sequence() -> u64 {
        objc2::rc::autoreleasepool(|_| {
            objc2_app_kit::NSPasteboard::generalPasteboard().changeCount() as u64
        })
    }

    fn read(clipboard: &mut Clipboard) -> Result<Option<Content>, Error> {
        // Text is the common case and avoids decoding an accompanying image.
        match clipboard.get_text() {
            Ok(text) => return Ok(Some(Content::Text(text))),
            Err(Error::ContentNotAvailable) => {}
            Err(error) => return Err(error),
        }
        match clipboard.get_image() {
            Ok(image) => Ok(Some(Content::Image {
                width: u32::try_from(image.width).unwrap_or(0),
                height: u32::try_from(image.height).unwrap_or(0),
                rgba: image.bytes.into_owned(),
            })),
            Err(Error::ContentNotAvailable) => Ok(None),
            Err(error) => Err(error),
        }
    }
    fn set(clipboard: &mut Clipboard, content: &Content) -> Result<(), Error> {
        match content {
            Content::Text(text) => clipboard.set_text(text),
            Content::Image {
                width,
                height,
                rgba,
            } => clipboard.set_image(ImageData {
                width: *width as usize,
                height: *height as usize,
                bytes: Cow::Borrowed(rgba),
            }),
        }
    }

    pub(super) fn run(
        cancel: CancellationToken,
        local: LocalUpdates,
        mut incoming: mpsc::Receiver<Update>,
        revision: Arc<AtomicU64>,
        connected: Arc<AtomicUsize>,
    ) {
        let mut clipboard = loop {
            if cancel.is_cancelled() {
                return;
            }
            match Clipboard::new() {
                Ok(clipboard) => break clipboard,
                Err(_) => thread::sleep(Duration::from_secs(1)),
            }
        };
        // Do not read or transfer the clipboard already present at startup.
        let mut observed = sequence();
        let mut last_read = observed;
        let mut last_digest = None;
        let mut pending = None;
        while !cancel.is_cancelled() {
            let now = sequence();
            if connected.load(Ordering::Acquire) == 0 {
                observed = now;
                last_read = now;
                last_digest = None;
                pending = None;
                if local.borrow().is_some() {
                    local.send_replace(None);
                }
                while incoming.try_recv().is_ok() {}
                thread::sleep(Duration::from_millis(100));
                continue;
            }
            if now != observed {
                observed = now;
                revision.fetch_add(1, Ordering::AcqRel);
            }
            if last_read != observed {
                match read(&mut clipboard) {
                    Ok(content) if sequence() == observed => {
                        last_read = observed;
                        if let Some(content) = content.filter(Content::valid) {
                            let digest = content.digest();
                            if last_digest != Some(digest) {
                                last_digest = Some(digest);
                                local.send_replace(Some(Arc::new(content)));
                            }
                        } else {
                            last_digest = None;
                            local.send_replace(None);
                        }
                    }
                    Err(Error::ClipboardOccupied) => {}
                    Err(_) => {
                        last_read = observed;
                        last_digest = None;
                        local.send_replace(None);
                    }
                    Ok(_) => {} // clipboard changed during the read
                }
            }
            // Retain only the newest pending remote update, with a bounded
            // retry for transient clipboard ownership conflicts.
            while let Ok(update) = incoming.try_recv() {
                pending = Some((update, 0));
            }
            if let Some(((content, at_revision, peer), attempts)) = pending.take() {
                if !peer.is_cancelled()
                    && at_revision == revision.load(Ordering::Acquire)
                    && sequence() == observed
                    && content.valid()
                {
                    let digest = content.digest();
                    if last_digest == Some(digest) { /* already present */
                    } else if set(&mut clipboard, &content).is_ok() {
                        observed = sequence();
                        last_read = observed;
                        last_digest = Some(digest);
                        // This OS change originated remotely, so it is never echoed.
                    } else if attempts < 5 {
                        pending = Some(((content, at_revision, peer), attempts + 1));
                    }
                }
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
}

pub(super) fn start(
    cancel: CancellationToken,
    local: LocalUpdates,
    incoming: mpsc::Receiver<Update>,
    revision: Arc<AtomicU64>,
    connected: Arc<AtomicUsize>,
) -> tokio::task::JoinHandle<()> {
    #[cfg(any(windows, target_os = "macos"))]
    return tokio::task::spawn_blocking(move || {
        platform::run(cancel, local, incoming, revision, connected)
    });
    #[cfg(not(any(windows, target_os = "macos")))]
    tokio::spawn(async move {
        let _ = (local, incoming, revision, connected);
        cancel.cancelled().await;
    })
}
