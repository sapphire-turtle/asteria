//! The real [`Opener`]: tracks fetched from the server by [`Stream`]s and decoded by
//! corundum-framework-audio's feeds, on a thread each; or, for a track saved for offline,
//! read from its saved file while offline or at the low quality.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use asteria_common_client::media_cache::safe_component;
use asteria_music_api::ItemId;
use corundum_framework_audio::feed::{FailedFeed, Watch, spawn_feed};
use corundum_framework_audio::{Feed, Opener, OutputConfig, TrackError};
use reqwest::header::HeaderValue;

use super::stream::{Stream, StreamRequest, StreamStatus, Timeouts};
use super::{OpenerSettings, Quality, QueueEntry};

/// A per-process stream directory this long unmodified belongs to a dead process.
const STALE_STREAM_DIR: Duration = Duration::from_secs(24 * 60 * 60);
/// A file in the stream directory whose mtime is refreshed whenever a stream starts.
const ALIVE_MARKER: &str = ".alive";

/// Makes `<cache root>/<library id>/stream/<process tag>/` and removes, beside it, the
/// directories last modified more than STALE_STREAM_DIR ago. The process tag is the pid and
/// 8 random hex digits. Returns the directory; the caller removes it at exit.
/// A `library_id` that is not one ordinary path component is `InvalidInput`: the server
/// chose it, and it must not lead the directory (or the sweep) outside `cache_root`.
pub fn stream_dir(cache_root: &Path, library_id: &str) -> io::Result<PathBuf> {
    if !safe_component(library_id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the library id is not usable as a directory name",
        ));
    }
    let base = cache_root.join(library_id).join("stream");
    std::fs::create_dir_all(&base)?;
    let now = SystemTime::now();
    if let Ok(siblings) = std::fs::read_dir(&base) {
        for sibling in siblings.flatten() {
            let stale = sibling
                .metadata()
                .ok()
                .filter(|m| m.is_dir())
                .and_then(|m| {
                    let marker = std::fs::metadata(sibling.path().join(ALIVE_MARKER))
                        .and_then(|m| m.modified())
                        .ok();
                    m.modified().ok().max(marker)
                })
                .and_then(|t| now.duration_since(t).ok())
                .is_some_and(|age| age > STALE_STREAM_DIR);
            if stale {
                let _ = std::fs::remove_dir_all(sibling.path());
            }
        }
    }
    let mut random = [0u8; 4];
    getrandom::fill(&mut random).map_err(|e| io::Error::other(e.to_string()))?;
    let dir = base.join(format!(
        "{}-{:08x}",
        std::process::id(),
        u32::from_le_bytes(random)
    ));
    std::fs::create_dir(&dir)?;
    Ok(dir)
}

/// Refreshes `<stream dir>/.alive` so other instances' sweeps see this directory as
/// live. `set_modified` rather than an empty write: on Windows an empty write to an
/// existing file does not reliably move the mtime, and the sweep would then read a
/// marker older than it is and drop a directory a process is still playing from.
/// A marker that cannot be refreshed is logged, not fatal — the track is still
/// playable, and the sweep only removes directories older than a day.
fn refresh_alive_marker(stream_dir: &Path) -> io::Result<()> {
    let marker = stream_dir.join(ALIVE_MARKER);
    std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&marker)
        .map_err(|e| {
            tracing::warn!(path = %marker.display(), error = %e, "opening the alive marker failed");
            e
        })?
        .set_modified(SystemTime::now())
        .map_err(|e| {
            tracing::warn!(path = %marker.display(), error = %e, "refreshing the alive marker failed");
            e
        })?;
    Ok(())
}

/// Where a track is played from, as the saved copies and the settings have it.
enum Origin {
    /// The saved offline audio (Ogg Opus), opened.
    Saved(File),
    /// Offline, and not saved.
    NotSaved,
    /// Fetched from the server.
    Server,
}

/// A stream the opener holds: dropping it cancels the fetch and, once the decoder thread
/// lets go too, removes the file.
struct Slot {
    id: ItemId,
    quality: Quality,
    stream: Arc<Stream>,
}

impl Slot {
    /// Whether this is the track, and its stream can still deliver it: one that failed
    /// (or was cancelled) is started afresh, which is what a retry needs.
    fn is(&self, id: &ItemId, quality: Quality) -> bool {
        self.id == *id
            && self.quality == quality
            && !matches!(self.stream.status(), StreamStatus::Failed(_))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.stream.cancel();
    }
}

/// Never reuse a path within the process: a dropped `Stream` removes its file by name.
static FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The real Opener: fetches from the settings' server into its `stream_dir`, at the
/// settings' quality, both as of the moment the fetch starts.
pub struct HttpOpener {
    settings: OpenerSettings,
    timeouts: Timeouts,
    current: Option<Slot>,
    preloaded: Option<Slot>,
}

impl HttpOpener {
    pub fn new(settings: OpenerSettings) -> HttpOpener {
        HttpOpener {
            settings,
            timeouts: Timeouts::default(),
            current: None,
            preloaded: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_timeouts(mut self, timeouts: Timeouts) -> HttpOpener {
        self.timeouts = timeouts;
        self
    }

    /// Offline, or at the low quality (the rendition that is saved), a track saved for offline
    /// plays from its file; offline, one that is not saved cannot play. Stats the store: on the
    /// player's thread, never the UI's.
    fn origin(&self, entry: &QueueEntry, quality: Quality) -> Origin {
        let Some(endpoint) = self.settings.endpoint() else {
            return Origin::Server;
        };
        let online = self.settings.online();
        if online && quality == Quality::Original {
            return Origin::Server;
        }
        let saved = endpoint
            .offline
            .as_ref()
            .zip(entry.media.file_hash.as_deref())
            .and_then(|(offline, hash)| offline.media(hash, Quality::Low.preset()))
            .and_then(|path| {
                File::open(&path)
                    .inspect_err(|e| {
                        tracing::warn!(path = %path.display(), error = %e, "opening a saved track failed");
                    })
                    .ok()
            });
        match saved {
            Some(file) => Origin::Saved(file),
            None if online => Origin::Server,
            None => Origin::NotSaved,
        }
    }

    fn start(
        &self,
        entry: &QueueEntry,
        quality: Quality,
        after: Option<Arc<Stream>>,
    ) -> Result<Slot, TrackError> {
        let Some(endpoint) = self.settings.endpoint() else {
            return Err(TrackError::Network("not connected".into()));
        };
        let id = &entry.media.id;
        let mut url = endpoint.url.clone();
        url.path_segments_mut()
            .map_err(|()| TrackError::Network("the server address cannot be a base".into()))?
            .pop_if_empty()
            .extend(["media", id.0.as_str(), quality.preset()]);
        let mut auth = HeaderValue::from_str(&format!("Bearer {}", endpoint.token.expose()))
            .map_err(|_| TrackError::Unauthorized)?;
        auth.set_sensitive(true);
        // Tells other instances' sweeps that this directory is alive.
        let _ = refresh_alive_marker(&endpoint.stream_dir);
        let n = FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let stream = Stream::start_with(
            StreamRequest {
                url,
                auth,
                path: endpoint.stream_dir.join(format!("{n}.part")),
                first_timeout: match quality {
                    Quality::Low => self.timeouts.prepare,
                    Quality::Original => self.timeouts.chunk,
                },
                after,
            },
            self.timeouts,
        )
        // A local disk problem is not the track's fault.
        .map_err(|e| TrackError::Network(format!("cannot write the stream file: {e}")))?;
        Ok(Slot {
            id: id.clone(),
            quality,
            stream,
        })
    }
}

impl Opener<QueueEntry> for HttpOpener {
    fn open(&mut self, entry: &QueueEntry, at_ms: u64, target: OutputConfig) -> Box<dyn Feed> {
        let id = &entry.media.id;
        let quality = self.settings.quality();
        match self.origin(entry, quality) {
            Origin::Saved(file) => {
                // A whole file: there is no stream to hold, and the last track's goes.
                self.current = None;
                return spawn_feed(Box::new(file), None, Some("ogg".into()), at_ms, target);
            }
            Origin::NotSaved => {
                self.current = None;
                return Box::new(FailedFeed(TrackError::Unplayable(
                    "not saved for offline".into(),
                )));
            }
            Origin::Server => {}
        }
        if self.current.as_ref().is_some_and(|s| s.is(id, quality)) {
            // Reuse it.
        } else if self.preloaded.as_ref().is_some_and(|s| s.is(id, quality)) {
            self.current = self.preloaded.take();
        } else {
            match self.start(entry, quality, None) {
                Ok(slot) => self.current = Some(slot),
                Err(e) => {
                    self.current = None;
                    return Box::new(FailedFeed(e));
                }
            }
        }
        let stream = self.current.as_ref().expect("just set").stream.clone();
        let hint = Path::new(&entry.media.path)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_owned);
        let reader = stream.reader();
        let watch: Arc<dyn Watch> = stream;
        spawn_feed(Box::new(reader), Some(watch), hint, at_ms, target)
    }

    fn preload(&mut self, next: Option<&QueueEntry>) {
        let Some(next) = next else {
            self.preloaded = None;
            return;
        };
        let (id, quality) = (&next.media.id, self.settings.quality());
        // A saved track needs no fetch, and offline nothing is fetched.
        if !matches!(self.origin(next, quality), Origin::Server) {
            self.preloaded = None;
            return;
        }
        if self.current.as_ref().is_some_and(|s| s.is(id, quality))
            || self.preloaded.as_ref().is_some_and(|s| s.is(id, quality))
        {
            return;
        }
        self.preloaded = None;
        let after = self.current.as_ref().map(|s| s.stream.clone());
        match self.start(next, quality, after) {
            Ok(slot) => self.preloaded = Some(slot),
            Err(e) => tracing::debug!("cannot preload the next track: {e:?}"),
        }
    }

    fn clear(&mut self) {
        self.current = None;
        self.preloaded = None;
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use asteria_common_client::profiles::Token;
    use tempfile::TempDir;

    use corundum_framework_audio::{Feed, FeedEvent, Opener, OutputConfig, TrackError, Wait};

    use super::super::stream::Timeouts;
    use super::super::test_server::{Script, TestServer};
    use super::super::{Endpoint, OpenerSettings, Quality, entry};
    use super::*;

    const TARGET: OutputConfig = OutputConfig {
        sample_rate: 48_000,
        channels: 2,
    };

    fn tone() -> Vec<u8> {
        std::fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tone.flac"))
            .unwrap()
    }

    fn endpoint(server: &TestServer, dir: &Path) -> Endpoint {
        Endpoint {
            url: server.url().join("/").unwrap(),
            token: Token::new("secret"),
            library_id: "lib".into(),
            stream_dir: dir.to_owned(),
            offline: None,
        }
    }

    /// The file hash of the tracks saved for offline in these tests.
    fn saved_hash() -> String {
        format!("blake3:{}", "ab".repeat(32))
    }

    /// A queue entry for `id` whose file is [`saved_hash`].
    fn saved_entry(id: &str) -> QueueEntry {
        let mut e = entry(id);
        e.media.file_hash = Some(saved_hash());
        e
    }

    /// Settings holding the test server and offline copies under `data`, with the Ogg Opus
    /// fixture saved as the offline audio of [`saved_hash`] when `copy` says so.
    fn settings_with_copies(
        server: &TestServer,
        dir: &TempDir,
        data: &TempDir,
        copy: bool,
    ) -> OpenerSettings {
        use asteria_common_client::offline::{OfflineHandle, OfflineStore};
        let store = OfflineStore::open(data.path(), "lib").unwrap();
        if copy {
            let opus = std::fs::read(
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tone.opus"),
            )
            .unwrap();
            store
                .put_media(&saved_hash(), "offline-audio", &opus)
                .unwrap();
        }
        // Never told the server answers, so it never syncs.
        let handle = OfflineHandle::start(
            store,
            Arc::new(crate::offline::MusicCatalog),
            server.url().join("/").unwrap(),
            Token::new("secret"),
            data.path().join("offline/settings.toml"),
            corundum_framework::egui::Context::default(),
        );
        let settings = OpenerSettings::new();
        settings.set_endpoint(Some(Endpoint {
            offline: Some(handle),
            ..endpoint(server, dir.path())
        }));
        settings
    }

    /// Settings holding the test server, at the original quality.
    fn settings(server: &TestServer, dir: &TempDir) -> OpenerSettings {
        let settings = OpenerSettings::new();
        settings.set_endpoint(Some(endpoint(server, dir.path())));
        settings
    }

    fn opener_on(settings: &OpenerSettings) -> HttpOpener {
        HttpOpener::new(settings.clone()).with_timeouts(Timeouts {
            chunk: Duration::from_secs(10),
            prepare: Duration::from_secs(20),
        })
    }

    fn opener(server: &TestServer, dir: &TempDir) -> HttpOpener {
        opener_on(&settings(server, dir))
    }

    fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !f() {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Polls to the end: the samples, and how it finished.
    fn drain(feed: &mut dyn Feed) -> (Vec<f32>, FeedEvent) {
        let mut pcm = Vec::new();
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < end, "the feed did not finish");
            match feed.poll() {
                FeedEvent::Pcm(p) => pcm.extend(p),
                FeedEvent::Waiting(_) => std::thread::sleep(Duration::from_millis(5)),
                last => return (pcm, last),
            }
        }
    }

    fn files(dir: &TempDir) -> usize {
        std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
            .count()
    }

    #[test]
    fn a_track_from_the_server_comes_out_as_pcm_then_end() {
        let server = TestServer::start(Script {
            body: tone(),
            ..Script::default()
        });
        let dir = TempDir::new().unwrap();
        let mut o = opener(&server, &dir);
        let mut feed = o.open(&entry("track"), 0, TARGET);
        let (pcm, last) = drain(feed.as_mut());
        assert_eq!(last, FeedEvent::End);
        let frames = pcm.len() / 2;
        assert!(frames.abs_diff(96_000) < 2_000, "{frames} frames");
        assert!(pcm.iter().fold(0.0f32, |m, v| m.max(v.abs())) > 0.2);
        assert_eq!(feed.duration_ms().map(|d| d / 100), Some(20));
    }

    /// The opener must leave the marker behind, and fresh: the sweep in `stream_dir`
    /// reads it to decide whether a sibling directory is stale.
    #[test]
    fn opening_a_track_leaves_a_fresh_alive_marker() {
        let server = TestServer::start(Script {
            body: tone(),
            ..Script::default()
        });
        let dir = TempDir::new().unwrap();
        let mut o = opener(&server, &dir);
        let (_, last) = drain(o.open(&entry("track"), 0, TARGET).as_mut());
        assert_eq!(last, FeedEvent::End);

        let marker = dir.path().join(ALIVE_MARKER);
        let mtime = std::fs::metadata(&marker)
            .expect("the opener leaves an alive marker behind")
            .modified()
            .unwrap();
        let before = std::time::SystemTime::now() - Duration::from_secs(60);
        assert!(
            mtime > before,
            "the marker must be fresh, got {mtime:?} before {before:?}"
        );
    }

    #[test]
    fn opening_again_at_a_position_reuses_the_fetched_file() {
        let server = TestServer::start(Script {
            body: tone(),
            ..Script::default()
        });
        let dir = TempDir::new().unwrap();
        let mut o = opener(&server, &dir);
        let e = entry("track");
        let (_, last) = drain(o.open(&e, 0, TARGET).as_mut());
        assert_eq!(last, FeedEvent::End);
        let (pcm, last) = drain(o.open(&e, 1_000, TARGET).as_mut());
        assert_eq!(last, FeedEvent::End);
        let frames = pcm.len() / 2;
        assert!(frames.abs_diff(48_000) < 3_000, "{frames} frames");
        assert_eq!(server.ranges().len(), 1);
        assert_eq!(files(&dir), 1);
    }

    #[test]
    fn low_quality_asks_for_offline_audio() {
        let server = TestServer::start(Script {
            body: tone(),
            ..Script::default()
        });
        let dir = TempDir::new().unwrap();
        let settings = settings(&server, &dir);
        settings.set_quality(Quality::Low);
        let mut o = opener_on(&settings);
        let (_, last) = drain(o.open(&entry("track"), 0, TARGET).as_mut());
        assert_eq!(last, FeedEvent::End);
        let paths = server.paths();
        assert!(
            paths[0].ends_with("/media/track/offline-audio"),
            "{paths:?}"
        );
    }

    #[test]
    fn the_settings_are_read_when_a_fetch_starts() {
        let server = TestServer::start(Script {
            body: tone(),
            ..Script::default()
        });
        let dir = TempDir::new().unwrap();
        let settings = settings(&server, &dir);
        let mut o = opener_on(&settings);
        let (_, last) = drain(o.open(&entry("a"), 0, TARGET).as_mut());
        assert_eq!(last, FeedEvent::End);
        settings.set_quality(Quality::Low);
        let (_, last) = drain(o.open(&entry("b"), 0, TARGET).as_mut());
        assert_eq!(last, FeedEvent::End);
        let paths = server.paths();
        assert!(paths[0].ends_with("/media/a/original"), "{paths:?}");
        assert!(paths[1].ends_with("/media/b/offline-audio"), "{paths:?}");
        // With no server, the next track cannot start.
        settings.set_endpoint(None);
        let mut feed = o.open(&entry("c"), 0, TARGET);
        assert_eq!(
            feed.poll(),
            FeedEvent::Failed(TrackError::Network("not connected".into()))
        );
    }

    #[test]
    fn offline_plays_the_saved_file() {
        let server = TestServer::start(Script {
            body: tone(),
            ..Script::default()
        });
        let (dir, data) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let settings = settings_with_copies(&server, &dir, &data, true);
        settings.set_online(false);
        let mut o = opener_on(&settings);
        let mut feed = o.open(&saved_entry("a"), 0, TARGET);
        o.preload(Some(&saved_entry("b")));
        let (pcm, last) = drain(feed.as_mut());
        assert_eq!(last, FeedEvent::End);
        let frames = pcm.len() / 2;
        assert!(frames.abs_diff(96_000) < 3_000, "{frames} frames");
        assert!(server.paths().is_empty(), "{:?}", server.paths());
        assert_eq!(files(&dir), 0);
    }

    #[test]
    fn low_quality_prefers_the_saved_file() {
        let server = TestServer::start(Script {
            body: tone(),
            ..Script::default()
        });
        let (dir, data) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let settings = settings_with_copies(&server, &dir, &data, true);
        assert!(settings.online());
        settings.set_quality(Quality::Low);
        let mut o = opener_on(&settings);
        let mut feed = o.open(&saved_entry("a"), 0, TARGET);
        o.preload(Some(&saved_entry("b")));
        let (pcm, last) = drain(feed.as_mut());
        assert_eq!(last, FeedEvent::End);
        assert!(!pcm.is_empty());
        std::thread::sleep(Duration::from_millis(100));
        assert!(server.paths().is_empty(), "{:?}", server.paths());
    }

    #[test]
    fn original_streams_even_when_saved() {
        let server = TestServer::start(Script {
            body: tone(),
            ..Script::default()
        });
        let (dir, data) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let settings = settings_with_copies(&server, &dir, &data, true);
        let mut o = opener_on(&settings);
        let (_, last) = drain(o.open(&saved_entry("a"), 0, TARGET).as_mut());
        assert_eq!(last, FeedEvent::End);
        let paths = server.paths();
        assert_eq!(paths.len(), 1, "{paths:?}");
        assert!(paths[0].ends_with("/media/a/original"), "{paths:?}");
    }

    #[test]
    fn offline_without_a_copy_is_unplayable() {
        let server = TestServer::start(Script {
            body: tone(),
            ..Script::default()
        });
        let (dir, data) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let settings = settings_with_copies(&server, &dir, &data, false);
        settings.set_online(false);
        let mut o = opener_on(&settings);
        let mut feed = o.open(&saved_entry("a"), 0, TARGET);
        assert_eq!(
            feed.poll(),
            FeedEvent::Failed(TrackError::Unplayable("not saved for offline".into()))
        );
        // Nor without any copies at all.
        let plain = OpenerSettings::new();
        plain.set_endpoint(Some(endpoint(&server, dir.path())));
        plain.set_online(false);
        let mut feed = opener_on(&plain).open(&entry("b"), 0, TARGET);
        assert_eq!(
            feed.poll(),
            FeedEvent::Failed(TrackError::Unplayable("not saved for offline".into()))
        );
        assert!(server.paths().is_empty(), "{:?}", server.paths());
    }

    #[test]
    fn a_404_is_unplayable() {
        let server = TestServer::start(Script {
            status: Some(404),
            ..Script::default()
        });
        let dir = TempDir::new().unwrap();
        let mut o = opener(&server, &dir);
        let (_, last) = drain(o.open(&entry("track"), 0, TARGET).as_mut());
        assert!(
            matches!(last, FeedEvent::Failed(TrackError::Unplayable(_))),
            "{last:?}"
        );
    }

    #[test]
    fn a_stalled_server_is_a_network_failure() {
        let server = TestServer::start(Script {
            body: tone(),
            stall_on: Some(1),
            ..Script::default()
        });
        let dir = TempDir::new().unwrap();
        let mut o = HttpOpener::new(settings(&server, &dir)).with_timeouts(Timeouts {
            chunk: Duration::from_millis(300),
            prepare: Duration::from_secs(20),
        });
        let (_, last) = drain(o.open(&entry("track"), 0, TARGET).as_mut());
        assert!(
            matches!(last, FeedEvent::Failed(TrackError::Network(_))),
            "{last:?}"
        );
    }

    #[test]
    fn preload_waits_for_the_current_track() {
        let server = TestServer::start(Script {
            body: tone(),
            first_delay: Duration::from_secs(2),
            ..Script::default()
        });
        let dir = TempDir::new().unwrap();
        let mut o = opener(&server, &dir);
        let mut feed = o.open(&entry("a"), 0, TARGET);
        o.preload(Some(&entry("b")));
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(
            server.paths().len(),
            1,
            "the next track was asked for early"
        );
        let (_, last) = drain(feed.as_mut());
        assert_eq!(last, FeedEvent::End);
        wait_until("the preload's request", || server.paths().len() == 2);
        let paths = server.paths();
        assert!(
            paths[0].contains("/a/") && paths[1].contains("/b/"),
            "{paths:?}"
        );
        // Opening it now uses the preloaded file.
        let (_, last) = drain(o.open(&entry("b"), 0, TARGET).as_mut());
        assert_eq!(last, FeedEvent::End);
        assert_eq!(server.paths().len(), 2);
    }

    #[test]
    fn clear_removes_the_temporary_files() {
        let server = TestServer::start(Script {
            body: tone(),
            ..Script::default()
        });
        let dir = TempDir::new().unwrap();
        let mut o = opener(&server, &dir);
        let (_, last) = drain(o.open(&entry("a"), 0, TARGET).as_mut());
        assert_eq!(last, FeedEvent::End);
        o.preload(Some(&entry("b")));
        assert!(files(&dir) >= 1);
        o.clear();
        wait_until("the files to go", || files(&dir) == 0);
    }

    #[test]
    fn no_endpoint_is_not_connected() {
        let mut o = HttpOpener::new(OpenerSettings::new());
        let mut feed = o.open(&entry("a"), 0, TARGET);
        assert_eq!(
            feed.poll(),
            FeedEvent::Failed(TrackError::Network("not connected".into()))
        );
    }

    #[test]
    fn other_tracks_are_dropped_when_a_new_one_opens() {
        let server = TestServer::start(Script {
            body: tone(),
            ..Script::default()
        });
        let dir = TempDir::new().unwrap();
        let mut o = opener(&server, &dir);
        for id in ["a", "b", "c"] {
            let (_, last) = drain(o.open(&entry(id), 0, TARGET).as_mut());
            assert_eq!(last, FeedEvent::End);
        }
        wait_until("older files to go", || files(&dir) == 1);
    }

    #[test]
    fn waiting_reports_preparing_for_a_slow_first_response() {
        let server = TestServer::start(Script {
            body: tone(),
            first_delay: Duration::from_secs(2),
            ..Script::default()
        });
        let dir = TempDir::new().unwrap();
        let settings = settings(&server, &dir);
        settings.set_quality(Quality::Low);
        let mut o = opener_on(&settings);
        let mut feed = o.open(&entry("track"), 0, TARGET);
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(Instant::now() < end, "never reported preparing");
            if feed.poll() == FeedEvent::Waiting(Wait::Preparing) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_failed_track_is_fetched_afresh_when_opened_again() {
        // The first request is refused with 401, later ones are served.
        let server = TestServer::start(Script {
            body: tone(),
            fail_first: 1,
            ..Script::default()
        });
        let dir = TempDir::new().unwrap();
        let mut o = opener(&server, &dir);
        let e = entry("track");
        let (_, last) = drain(o.open(&e, 0, TARGET).as_mut());
        assert!(matches!(last, FeedEvent::Failed(_)), "{last:?}");
        let (pcm, last) = drain(o.open(&e, 0, TARGET).as_mut());
        assert_eq!(last, FeedEvent::End);
        assert!(!pcm.is_empty());
        assert_eq!(files(&dir), 1);
    }

    #[test]
    fn a_preload_that_failed_is_fetched_afresh() {
        let server = TestServer::start(Script {
            body: tone(),
            fail_first: 1,
            ..Script::default()
        });
        let dir = TempDir::new().unwrap();
        let mut o = opener(&server, &dir);
        o.preload(Some(&entry("b")));
        // The request's arrival alone is not enough: `open()` checks the preloaded slot
        // synchronously, so wait for the slot itself to be recorded as failed before
        // opening again — that subsumes the old count check and the sleep that papered
        // over the same race.
        wait_until("the preloaded slot to be recorded failed", || {
            o.preloaded
                .as_ref()
                .is_some_and(|s| matches!(s.stream.status(), StreamStatus::Failed(_)))
        });
        let (_, last) = drain(o.open(&entry("b"), 0, TARGET).as_mut());
        assert_eq!(last, FeedEvent::End);
    }

    #[test]
    fn a_dropped_feed_stops_waiting_for_bytes() {
        let server = TestServer::start(Script {
            body: tone(),
            first_delay: Duration::from_secs(2),
            ..Script::default()
        });
        let dir = TempDir::new().unwrap();
        let mut o = opener(&server, &dir);
        let mut feed = o.open(&entry("track"), 0, TARGET);
        let stream = o.current.as_ref().unwrap().stream.clone();
        wait_until("the reader to wait", || {
            matches!(feed.poll(), FeedEvent::Waiting(Wait::Buffering))
                && stream.status() == StreamStatus::Waiting(Wait::Buffering)
        });
        drop(feed);
        wait_until("the reader to stop waiting", || {
            stream.status() == StreamStatus::Fetching
        });
        // Only the opener and this test hold the stream once the thread has gone.
        wait_until("the decoder thread to go", || {
            Arc::strong_count(&stream) <= 3
        });
    }

    /// Refreshing the marker must move its mtime even when the file already exists and
    /// is written empty. An empty write does not reliably do that on Windows, which is
    /// why the refresh goes through `set_modified`. Calls the production helper, so
    /// reverting it to a plain write fails here.
    #[test]
    fn refreshing_an_existing_marker_moves_its_mtime() {
        let root = TempDir::new().unwrap();
        let marker = root.path().join(ALIVE_MARKER);
        std::fs::write(&marker, b"").unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(25 * 3600);
        // Opened for writing: `set_modified` needs write access, and a read-only
        // handle is denied it on Windows (ERROR_ACCESS_DENIED).
        std::fs::OpenOptions::new()
            .write(true)
            .open(&marker)
            .unwrap()
            .set_modified(old)
            .unwrap();

        refresh_alive_marker(root.path()).unwrap();

        let mtime = std::fs::metadata(&marker).unwrap().modified().unwrap();
        assert!(
            mtime > old,
            "the marker's mtime must move past {old:?}, got {mtime:?}"
        );
    }

    #[test]
    #[cfg(unix)]
    fn a_live_marker_keeps_an_old_directory() {
        let root = TempDir::new().unwrap();
        let base = root.path().join("lib").join("stream");
        let d = base.join("live");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(ALIVE_MARKER), b"").unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(25 * 3600);
        std::fs::File::open(&d).unwrap().set_modified(old).unwrap();
        stream_dir(root.path(), "lib").unwrap();
        assert!(d.exists());
    }

    #[test]
    #[cfg(unix)]
    fn stream_dir_removes_only_stale_siblings() {
        let root = TempDir::new().unwrap();
        let base = root.path().join("lib").join("stream");
        std::fs::create_dir_all(&base).unwrap();
        let ago = |h: u64| std::time::SystemTime::now() - Duration::from_secs(h * 3600);
        for (name, h) in [("old", 25), ("recent", 1)] {
            let d = base.join(name);
            std::fs::create_dir(&d).unwrap();
            std::fs::write(d.join("x"), b"x").unwrap();
            std::fs::File::open(&d)
                .unwrap()
                .set_modified(ago(h))
                .unwrap();
        }
        let mine = stream_dir(root.path(), "lib").unwrap();
        assert!(mine.is_dir());
        assert_eq!(mine.parent().unwrap(), base);
        assert!(!base.join("old").exists());
        assert!(base.join("recent").exists());
        let tag = mine.file_name().unwrap().to_str().unwrap();
        let (pid, hex) = tag.split_once('-').unwrap();
        assert_eq!(pid, std::process::id().to_string());
        assert_eq!(hex.len(), 8);
        assert!(hex.bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn stream_dir_rejects_an_unsafe_library_id() {
        let outer = TempDir::new().unwrap();
        let root = outer.path().join("cache");
        std::fs::create_dir(&root).unwrap();
        let victim = outer.path().join("victim");
        std::fs::create_dir_all(victim.join("stream").join("old")).unwrap();
        let absolute = outer.path().join("abs").to_str().unwrap().to_owned();
        for id in [
            "..",
            "../x",
            "a/b",
            "a\\b",
            "",
            ".hidden",
            absolute.as_str(),
        ] {
            let err = stream_dir(&root, id).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{id:?}");
        }
        assert!(victim.join("stream").join("old").exists());
        assert!(!outer.path().join("abs").exists());
        assert!(!outer.path().join("x").exists());
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
    }
}
