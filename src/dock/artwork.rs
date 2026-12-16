//! Shell artwork stays on one COM worker; both successes and failures are cached by size.
use crate::indexer::IconPixels;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

type Key = (String, i32);
type Request = (Key, u64, String);
type Reply = (Key, u64, Option<Arc<IconPixels>>);
type Worker = (mpsc::Sender<Request>, mpsc::Receiver<Reply>);
#[derive(Default)]
pub struct Artwork {
    cache: HashMap<Key, Option<Arc<IconPixels>>>,
    pending: HashMap<Key, u64>,
    next_ticket: u64,
    worker: Option<Worker>,
    /// Set while a WM_ARTWORK is on its way, so a batch of icons costs one relayout.
    posted: Arc<AtomicBool>,
}
impl Artwork {
    pub fn request(&mut self, hwnd: HWND, id: &str, path: Option<&str>, size: i32) -> Option<Arc<IconPixels>> {
        let key = (id.to_owned(), size);
        if let Some(pixels) = self.cache.get(&key) {
            return pixels.clone();
        }
        if self.pending.contains_key(&key) {
            return None;
        }
        if self.worker.is_none() {
            let (send, requests) = mpsc::channel::<Request>();
            let (replies, receive) = mpsc::channel();
            let window = hwnd.0 as usize;
            let posted = self.posted.clone();
            if std::thread::Builder::new()
                .name("dock icons".into())
                .spawn(move || {
                    let apartment = leanshell_platform_win::ComApartment::sta().ok();
                    for (key, ticket, path) in requests {
                        let pixels = apartment
                            .as_ref()
                            .and_then(|_| super::tray::app_pixels(&path, key.1))
                            .map(Arc::new);
                        if replies.send((key, ticket, pixels)).is_err() {
                            break;
                        }
                        if !posted.swap(true, Ordering::AcqRel) {
                            // SAFETY: The message transfers no pointers. If the window is
                            // gone or its queue is full, allow the next reply to retry.
                            let result = unsafe {
                                PostMessageW(Some(HWND(window as _)), super::WM_ARTWORK, WPARAM(0), LPARAM(0))
                            };
                            if result.is_err() {
                                posted.store(false, Ordering::Release);
                            }
                        }
                    }
                })
                .is_err()
            {
                self.cache.insert(key, None);
                return None;
            }
            self.worker = Some((send, receive));
        }
        let Some((send, _)) = &self.worker else {
            return None;
        };
        let target_path = path
            .map(str::to_owned)
            .unwrap_or_else(|| format!("shell:AppsFolder\\{id}"));
        self.next_ticket = self.next_ticket.wrapping_add(1);
        if send.send((key.clone(), self.next_ticket, target_path)).is_ok() {
            self.pending.insert(key, self.next_ticket);
        } else {
            self.cache.insert(key, None);
        }
        None
    }

    pub fn retire(&mut self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        let retired: HashSet<_> = ids.iter().map(String::as_str).collect();
        self.cache.retain(|(id, _), _| !retired.contains(id.as_str()));
        self.pending.retain(|(id, _), _| !retired.contains(id.as_str()));
    }

    pub fn drain(&mut self) {
        if let Some((_, replies)) = &self.worker {
            // Clear first: a reply landing after the loop posts a new message.
            self.posted.store(false, Ordering::Release);
            while let Ok((key, ticket, pixels)) = replies.try_recv() {
                // A replaced app can reuse the same ID and size while its old
                // artwork is still loading. Never apply the obsolete reply.
                if self.pending.get(&key) != Some(&ticket) {
                    continue;
                }
                self.pending.remove(&key);
                // Keep a bounded set of sizes when repeatedly switching monitors.
                if self.cache.len() >= 4096 {
                    self.cache.clear();
                }
                self.cache.insert(key, pixels);
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retired_artwork_cannot_overwrite_an_app_reusing_the_same_id() {
        let mut artwork = Artwork::default();
        let (send, requests) = mpsc::channel();
        let (replies, receive) = mpsc::channel();
        artwork.worker = Some((send, receive));
        artwork.cache.insert(("app".into(), 48), None);
        artwork.cache.insert(("keep".into(), 32), None);
        artwork.request(HWND::default(), "app", Some("old"), 32);
        let (key, old, _) = requests.try_recv().unwrap();
        artwork.retire(&["app".into()]);
        assert!(!artwork.cache.contains_key(&("app".into(), 48)));
        assert!(artwork.cache.contains_key(&("keep".into(), 32)));
        artwork.request(HWND::default(), "app", Some("new"), 32);
        let (_, new, _) = requests.try_recv().unwrap();
        assert_ne!(new, old);
        replies.send((key.clone(), old, None)).unwrap();
        artwork.drain();
        assert!(!artwork.cache.contains_key(&key));
        assert_eq!(artwork.pending.get(&key), Some(&new));
        replies.send((key.clone(), new, None)).unwrap();
        artwork.drain();
        assert!(artwork.cache.contains_key(&key));
        assert!(artwork.pending.is_empty());
    }

    #[test]
    fn failed_sizes_are_cached_separately() {
        let mut artwork = Artwork::default();
        artwork.cache.insert(("app".into(), 32), None);
        assert!(artwork.cache.contains_key(&("app".into(), 32)));
        assert!(!artwork.cache.contains_key(&("app".into(), 48)));
        assert!(artwork.request(HWND::default(), "app", Some("missing"), 32).is_none());
        assert!(artwork.worker.is_none());
    }
}
