# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.3](https://github.com/sapphire-turtle/asteria/compare/v0.1.2...v0.1.3) - 2026-12-17

### Added

- *(music)* the phone's playback bar says why playback stopped ([#26](https://github.com/sapphire-turtle/asteria/pull/26))

### Fixed

- *(music)* review round 2 — bind the bar's tests to widget roles, not x order
- *(music)* review round 1 on the compact bar's error icon

### Other

- *(organize)* assert the dry run leaves the queue free, not that it jumps it
- *(organize)* pin the dry run against the batch in front of it, not a gate on the commit
- *(organize)* hold the queue with an upload commit so the dry run must answer past it
- *(organize)* hold the queue with a real batch while the dry run answers
- *(organize)* dry run does not hold the write queue
- *(offline)* pin before going online in the backoff test too
- *(offline)* pin before going online in the full-sync test too
- *(offline)* make the sync ordering deterministic, not just waited on
- *(offline)* wait for the async unpin cleanup and the merged poll failure
- Merge pull request #95 from sapphire-turtle/maintain/asteria-narrow-bar-error
- *(music)* name the wait after what it checks — the preloaded slot's failure
- *(music)* wait for the preloaded slot to be recorded failed, not just the request to arrive
- *(music)* a_preload_that_failed_is_fetched_afresh waits for the first request, not exactly one

## [0.1.2](https://github.com/sapphire-turtle/asteria/compare/v0.1.1...v0.1.2) - 2026-12-09

### Fixed

- *(packaging)* the Windows ffmpeg is pinned to a month-end build BtbN keeps: the build
  pinned before had been deleted, so v0.1.1 has no Windows or macOS package of Photos (and
  no macOS headless Music), and an installed Photos on Windows or macOS stays at 0.1.0.
  0.1.2 carries every package again.

## [0.1.1](https://github.com/sapphire-turtle/asteria/compare/v0.1.0...v0.1.1) - 2026-12-08

### Added

- *(server)* metadata edits and ratings are undoable journal operations
- *(server)* the server's corundum Journal, its context and mappings
- *(server)* uploads and relinks are undoable journal operations
- *(server)* organize runs its batches in the corundum Journal
- *(server)* corundum 0.12, and the journal directory prepared at start
- *(server)* ops.apply merges rating operations by time (API 2.4)
- *(server)* the offline-image preset (1024px, WebP quality 70)
- *(client)* shared stars widget and the pending ratings count
- *(client)* Session::rate queues ratings, online or offline
- *(client)* OpQueue sends queued ratings with ops.apply
- *(client)* the rating queue file (JSONL, coalesced, compacted)
- *(photos)* save folders for offline, and show in low quality
- *(music)* save albums, artists and playlists for offline, and play them without the server
- *(client)* the save-for-offline toggle and the Offline settings page
- *(client)* sessions go offline and answer from the saved copies
- *(client)* offline catalogs and the sync thread
- *(client)* the offline store (pins, answer copies, media) and the known libraries
- *(photos)* ratings go through the queue and work offline
- *(photos)* the offline catalog of folders
- *(music)* rate tracks from rows and the side pane ([#19](https://github.com/sapphire-turtle/asteria/pull/19))
- *(music)* the offline catalog of albums, artists and playlists

### Fixed

- *(deps)* build with the cargo group updates
- *(server)* an undo answers once the folders it emptied are gone
- *(server)* status keeps request indices; dry runs fold hash_mismatch; MCP guidance covers undo and BUSY
- *(server)* an upload settles before it answers, and a media file undoes with its sidecar
- *(server)* an organize batch that cannot start in time is busy
- *(server)* the undo policy has no count limit, and a test pins it
- *(ops)* one rating that cannot be written no longer fails the batch
- *(client)* ratings reach the file during a send; the queue checks its library
- *(photos)* the grid's star badge draws Session::rating_of
- *(client)* share the status-bar notice; narrow photos shows it at the foot
- *(client)* a new rating ends the queue's backoff; report ratings lost on exit
- *(client)* keep unreadable queue lines through compaction
- *(client)* open offline only when something of the library is saved
- *(client)* pin_info and pins read sizes worked out when the copies change
- *(client)* refetch the listing once a degraded server answers again
- *(client)* a full or failed offline sync no longer runs again on every library.info
- *(client)* clear_all resyncs surviving pins; a stopped sync writes nothing
- *(photos)* editors read the view's offline flag; tidy notice_since and imports
- *(photos)* show preview when an older server has no offline-image
- *(music)* offline artist parts match names the way the server groups them

### Other

- *(core)* serde_json is a dev-dependency now
- *(core)* drop asteria's own journal for corundum's
- *(server)* the interrupted-batch doc comment sits on its test
- *(client)* wait for the unpinned copies to go as well as the media
- *(client)* the backlog test waits for the appender to write it
- *(client)* session.rs shares the server helper; soften the ops comment
- *(client)* give the backoff test a wider margin against a stalled thread
- *(client)* the Offline page tests wait for the sync to finish before clicking
- update Cargo.toml dependencies
- *(photos)* offline tests no longer depend on the external image tool
- update Cargo.lock dependencies
- *(music)* say the player's state when it does not start playing
- *(music)* drop the trailing blank line of music.ftl

## [0.1.0](https://github.com/sapphire-turtle/asteria/releases/tag/v0.1.0) - 2026-11-06

The first release: two self-hosted apps, photos and music, each a server for a library of
your own files and a desktop app that browses it, and an MCP endpoint for AI agents. Earlier
builds were the pre-releases `v0.1.0-rc.1` to `rc.3`.

### Libraries and servers

- A library is a folder of your files, used as it is: metadata goes in standard places (XMP
  sidecars for photos; tags and `.m3u8` / `.m3u` playlists for music), and the server's
  index, thumbnails and journal live outside it and can be rebuilt.
- `asteria-photos` and `asteria-music`: `init` (create or adopt a library), `serve`,
  `api-key add|list|retire|restore|rotate` (one key per device, acting as the library's
  owner), and `update`, which replaces a downloaded binary with the newest release.
- The library is watched for changes and rescanned every 15 minutes; files are identified
  by content hash, so a moved file keeps its ratings and playlist entries.
- Thumbnails and covers are made by the server itself for the common formats. Photos uses
  `vipsthumbnail` for HEIC, AVIF, some RAW and very large images, and `ffmpeg` for video;
  music needs no external tool, and makes its low-bitrate Ogg Opus copies itself.
- Uploads into `Inbox/` (photos): resumable chunked sessions, a duplicate check by content
  hash, and grouped files (a Live Photo's HEIC and MOV) placed together or not at all.
- File operations (move, rename, trash) in batches with a dry run, a journal, history and
  undo. A move never replaces an existing file (one atomic rename where the OS has one),
  never goes through a symbolic link out of the library, and renames that change only the
  case work on case-insensitive filesystems.
- Several servers on different hosts may share one library (over NFS, say), each with its
  own journal and cache.

### MCP

- Both servers speak the Model Context Protocol at `<server>/mcp`: browsing the library,
  `media_update` for ratings, tags and descriptions, `organize_apply` with its status, undo
  and history, and `media_preview`; music adds albums, artists and playlists. What an agent
  changes is journaled as `agent`.

### Desktop apps

- Photos: a grid of the library's folders with thumbnails, a detail pane with a preview,
  the rating, colour label, keywords, hierarchical tags and description (written to the
  sidecars by the server), a full-screen viewer, and uploads by drag and drop.
- Music: albums, artists and playlists, streamed playback that starts before the download
  ends and seeks within it, the volume, and a low-quality mode for slow connections.
- Several servers can be registered and switched from the status bar. On first start the
  app asks where the library is: on another server, or on this computer, where it sets up
  the server, its API key and (if you want) a background service (systemd, launchd, Task
  Scheduler), managed later in Settings › Local server.
- Settings › About shows the version and updates: an installed app checks for a new
  release once a day, verifies its signature and applies it when you choose to.
- English and Japanese.

### Packages

- On each release: the desktop apps as a Windows installer, a universal macOS DMG and a
  Linux AppImage, signed for the updater (the Windows installer is not code-signed yet),
  and the headless servers for Linux x86_64 and aarch64, macOS aarch64 and Windows x86_64.
  The Windows and macOS photos packages carry ffmpeg (and on Windows libvips), outside the
  user's `PATH`.

### Known limitations

- No offline cache in the clients yet: without a connection to the server, the library is
  not shown.
- One user per library (the owner); tokens travel over plain HTTP, so expose a server only
  on a LAN or a VPN.
- Music does not yet show the library by folder, ratings, shuffle and repeat, gapless
  playback or the media keys.
