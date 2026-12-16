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
const CACHE_LIMIT: usize = 4096;
enum Entry {
    Pending(u64),
    Ready(Option<Arc<IconPixels>>),
}

#[derive(Default)]
pub struct Artwork {
    // Physical size first so pending, negative and warm hits all borrow the ID.
    cache: HashMap<i32, HashMap<String, Entry>>,
    next_ticket: u64,
    worker: Option<Worker>,
    /// Set while a WM_ARTWORK is on its way, so a batch of icons costs one repaint.
    posted: Arc<AtomicBool>,
}
impl Artwork {
    pub fn get(&self, id: &str, size: i32) -> Option<&Arc<IconPixels>> {
        match self.cache.get(&size)?.get(id)? {
            Entry::Ready(pixels) => pixels.as_ref(),
            Entry::Pending(_) => None,
        }
    }

    pub fn prepare<'a>(
        &mut self,
        hwnd: HWND,
        size: i32,
        visible: impl Iterator<Item = (&'a str, Option<&'a str>)> + Clone,
    ) {
        self.drain();
        if self.cache.values().map(HashMap::len).sum::<usize>() >= CACHE_LIMIT {
            // Keep the active page, including requests still in flight. Pruned
            // replies cannot replace a new request because every ticket is unique.
            let keep: HashSet<_> = visible.clone().map(|(id, _)| id).collect();
            self.cache.retain(|&px, _| px == size);
            if let Some(entries) = self.cache.get_mut(&size) {
                entries.retain(|id, _| keep.contains(id.as_str()));
            }
        }
        for (id, path) in visible {
            self.request(hwnd, id, path, size);
        }
    }

    fn request(&mut self, hwnd: HWND, id: &str, path: Option<&str>, size: i32) {
        let entries = self.cache.entry(size).or_default();
        if entries.contains_key(id) {
            return;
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
                entries.insert(id.to_owned(), Entry::Ready(None));
                return;
            }
            self.worker = Some((send, receive));
        }
        let Some((send, _)) = &self.worker else {
            return;
        };
        let target_path = path
            .map(str::to_owned)
            .unwrap_or_else(|| format!("shell:AppsFolder\\{id}"));
        self.next_ticket = self.next_ticket.wrapping_add(1);
        let ticket = self.next_ticket;
        let state = if send.send(((id.to_owned(), size), ticket, target_path)).is_ok() {
            Entry::Pending(ticket)
        } else {
            Entry::Ready(None)
        };
        entries.insert(id.to_owned(), state);
    }

    pub fn retire(&mut self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        self.cache.retain(|_, entries| {
            for id in ids {
                entries.remove(id);
            }
            !entries.is_empty()
        });
    }

    pub fn drain(&mut self) {
        if let Some((_, replies)) = &self.worker {
            // Clear first: a reply landing after the loop posts a new message.
            self.posted.store(false, Ordering::Release);
            while let Ok((key, ticket, pixels)) = replies.try_recv() {
                // A replaced app can reuse the same ID and size while its old
                // artwork is still loading. Never apply the obsolete reply.
                let (id, size) = key;
                if let Some(entry) = self.cache.get_mut(&size).and_then(|entries| entries.get_mut(&id))
                    && matches!(entry, Entry::Pending(active) if *active == ticket)
                {
                    *entry = Entry::Ready(pixels);
                }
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
        artwork
            .cache
            .entry(48)
            .or_default()
            .insert("app".into(), Entry::Ready(None));
        artwork
            .cache
            .entry(32)
            .or_default()
            .insert("keep".into(), Entry::Ready(None));
        artwork.request(HWND::default(), "app", Some("old"), 32);
        let (key, old, _) = requests.try_recv().unwrap();
        artwork.retire(&["app".into()]);
        assert!(!artwork.cache.contains_key(&48));
        assert!(artwork.cache[&32].contains_key("keep"));
        artwork.request(HWND::default(), "app", Some("new"), 32);
        let (_, new, _) = requests.try_recv().unwrap();
        assert_ne!(new, old);
        replies.send((key.clone(), old, None)).unwrap();
        artwork.drain();
        assert!(matches!(artwork.cache[&32]["app"], Entry::Pending(ticket) if ticket == new));
        replies.send((key, new, None)).unwrap();
        artwork.drain();
        assert!(matches!(artwork.cache[&32]["app"], Entry::Ready(None)));
    }

    #[test]
    fn scrolling_only_loads_new_slots_and_monitor_changes_use_a_different_size() {
        let mut artwork = Artwork::default();
        let (send, requests) = mpsc::channel();
        let (replies, receive) = mpsc::channel();
        artwork.worker = Some((send, receive));
        let apps = [("a", None), ("b", None), ("c", None)];
        let hwnd = HWND::default();
        artwork.prepare(hwnd, 32, apps[..2].iter().copied());
        artwork.prepare(hwnd, 32, apps[1..].iter().copied());
        let keys: Vec<_> = requests.try_iter().collect();
        assert_eq!(keys.len(), 3);
        for (key, ticket, _) in keys {
            replies.send((key, ticket, None)).unwrap();
        }
        artwork.prepare(hwnd, 32, apps[..2].iter().copied());
        assert_eq!(requests.try_iter().count(), 0);
        artwork.prepare(hwnd, 48, apps[..2].iter().copied());
        assert_eq!(requests.try_iter().count(), 2);

        let stale = artwork.cache.entry(24).or_default();
        for n in 0..CACHE_LIMIT {
            stale.insert(n.to_string(), Entry::Ready(None));
        }
        artwork.prepare(hwnd, 48, apps[..2].iter().copied());
        assert_eq!(requests.try_iter().count(), 0);
        assert_eq!(artwork.cache.len(), 1);
        assert_eq!(artwork.cache[&48].len(), 2);
    }

    #[test]
    fn failed_sizes_are_cached_separately() {
        let mut artwork = Artwork::default();
        artwork
            .cache
            .entry(32)
            .or_default()
            .insert("app".into(), Entry::Ready(None));
        assert!(artwork.cache[&32].contains_key("app"));
        assert!(!artwork.cache.contains_key(&48));
        artwork.request(HWND::default(), "app", Some("missing"), 32);
        assert!(artwork.worker.is_none());
    }
}
