use super::{
    art,
    state::{Dirty, State, StateUpdater, replace_if_neq},
};
use crate::mpv;
use mpris_server::{
    LoopStatus, Metadata, PlaybackRate, PlaybackStatus, PlayerInterface, Property, RootInterface,
    Time, TrackId, Volume, builder::MetadataBuilder,
};
use std::{borrow::Cow, env, fs, path::PathBuf, sync::OnceLock};
use url::Url;
use zbus::{ObjectPath, fdo};
use zruntime::lock::OnceCell;

impl RootInterface for super::Player {
    async fn raise(&self) -> fdo::Result<()> {
        Ok(())
    }

    async fn quit(&self) -> fdo::Result<()> {
        let cmd = mpv::NamedCommand::Quit { code: None };
        Ok(self.mpv.command(cmd).await?)
    }

    async fn can_quit(&self) -> fdo::Result<bool> {
        Ok(true)
    }

    async fn fullscreen(&self) -> fdo::Result<bool> {
        Ok(self.state.read().await.fullscreen)
    }

    async fn set_fullscreen(&self, value: bool) -> zbus::Result<()> {
        Ok(self.mpv.set_property("fullscreen", value).await?)
    }

    async fn can_set_fullscreen(&self) -> fdo::Result<bool> {
        Ok(true)
    }

    async fn can_raise(&self) -> fdo::Result<bool> {
        Ok(false)
    }

    async fn has_track_list(&self) -> fdo::Result<bool> {
        Ok(false)
    }

    async fn identity(&self) -> fdo::Result<String> {
        Ok("mpv Media Player".into())
    }

    async fn desktop_entry(&self) -> fdo::Result<String> {
        Ok("mpv".into())
    }

    async fn supported_uri_schemes(&self) -> fdo::Result<Vec<String>> {
        static SUPPORTED_URI_SCHEMES: OnceCell<Vec<String>> = OnceCell::new();
        let schemes = SUPPORTED_URI_SCHEMES
            .get_or_try_init(|| async {
                // A list, not a comma-separated string. Some entries repeat.
                let mut schemes: Vec<String> = self.mpv.get_property("protocol-list").await?;
                schemes.sort_unstable();
                schemes.dedup();
                Ok::<_, mpv::Error>(schemes)
            })
            .await?;
        Ok(schemes.clone())
    }

    async fn supported_mime_types(&self) -> fdo::Result<Vec<String>> {
        static MIME_TYPES: OnceLock<Vec<String>> = OnceLock::new();
        Ok(MIME_TYPES.get_or_init(mpv_desktop_mime_types).clone())
    }
}

/// Reads the `MimeType` list from mpv's desktop entry.
fn mpv_desktop_mime_types() -> Vec<String> {
    let data_home = env::var_os("XDG_DATA_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")));
    let data_dirs = env::var_os("XDG_DATA_DIRS")
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    data_home
        .into_iter()
        .chain(env::split_paths(&data_dirs))
        .filter_map(|dir| fs::read_to_string(dir.join("applications/mpv.desktop")).ok())
        .find_map(|entry| {
            entry.lines().find_map(|line| {
                let types = line.strip_prefix("MimeType=")?;
                Some(types.split_terminator(';').map(str::to_owned).collect())
            })
        })
        .unwrap_or_else(|| {
            tracing::error!("Failed to find MimeType in mpv.desktop");
            Vec::new()
        })
}

impl PlayerInterface for super::Player {
    async fn next(&self) -> fdo::Result<()> {
        let cmd = mpv::NamedCommand::PlaylistNext;
        Ok(self.mpv.command(cmd).await?)
    }

    async fn previous(&self) -> fdo::Result<()> {
        let cmd = mpv::NamedCommand::PlaylistPrev;
        Ok(self.mpv.command(cmd).await?)
    }

    async fn pause(&self) -> fdo::Result<()> {
        Ok(self.mpv.set_property("pause", true).await?)
    }

    async fn play_pause(&self) -> fdo::Result<()> {
        let cmd = mpv::ListCommand::Cycle("pause");
        Ok(self.mpv.command(cmd).await?)
    }

    async fn stop(&self) -> fdo::Result<()> {
        use mpv::SeekMode::*;
        self.pause().await?;
        let cmd = mpv::NamedCommand::Seek {
            target: 0.0.into(),
            flags: Some(Absolute.into()),
        };
        Ok(self.mpv.command(cmd).await?)
    }

    async fn play(&self) -> fdo::Result<()> {
        Ok(self.mpv.set_property("pause", false).await?)
    }

    async fn seek(&self, offset: Time) -> fdo::Result<()> {
        use mpv::{SeekMode::*, SeekPrecision::*};
        let cmd = mpv::NamedCommand::Seek {
            target: offset.into(),
            flags: Some((Relative, Exact).into()),
        };
        Ok(self.mpv.command(cmd).await?)
    }

    async fn set_position(&self, track_id: TrackId, position: Time) -> fdo::Result<()> {
        let id = track_id
            .strip_prefix("/io/mpv/playlist_entry_id/")
            .map(str::parse)
            .transpose()
            .map_err(|e| fdo::Error::InvalidArgs(format!("Invalid track ID: {e}")))?;
        if id.is_some() && id == self.state.read().await.playlist_entry_id {
            let value: mpv::Seconds = position.into();
            self.mpv.set_property("playback-time", value).await?;
            return Ok(());
        }
        Err(fdo::Error::InvalidArgs("Invalid track ID".into()))
    }

    async fn open_uri(&self, uri: String) -> fdo::Result<()> {
        let cmd = mpv::NamedCommand::Loadfile {
            url: uri,
            flags: Some(mpv::LoadFlags::Replace),
            index: None,
            options: None,
        };
        Ok(self.mpv.command(cmd).await?)
    }

    async fn playback_status(&self) -> fdo::Result<PlaybackStatus> {
        Ok(self.state.read().await.playback_status())
    }

    async fn loop_status(&self) -> fdo::Result<LoopStatus> {
        Ok(self.state.read().await.loop_status())
    }

    async fn set_loop_status(&self, loop_status: LoopStatus) -> zbus::Result<()> {
        self.mpv
            .set_property(
                "loop-file",
                match loop_status {
                    LoopStatus::Track => "inf",
                    _ => "no",
                },
            )
            .await?;
        self.mpv
            .set_property(
                "loop-playlist",
                match loop_status {
                    LoopStatus::Playlist => "inf",
                    _ => "no",
                },
            )
            .await?;
        Ok(())
    }

    async fn rate(&self) -> fdo::Result<PlaybackRate> {
        Ok(self.state.read().await.speed)
    }

    async fn set_rate(&self, rate: PlaybackRate) -> zbus::Result<()> {
        // The spec says a rate of 0.0 should act like Pause.
        if rate == 0.0 {
            return Ok(self.mpv.set_property("pause", true).await?);
        }
        Ok(self.mpv.set_property("speed", rate).await?)
    }

    async fn shuffle(&self) -> fdo::Result<bool> {
        Ok(self.state.read().await.shuffle)
    }

    async fn set_shuffle(&self, shuffle: bool) -> zbus::Result<()> {
        // Don't reshuffle if already shuffled.
        if self.state.read().await.shuffle == shuffle {
            return Ok(());
        }
        // Changing mpv's `shuffle` option doesn't reorder the current playlist,
        // so do that explicitly. The option is still set so `Shuffle` follows.
        let cmd = if shuffle {
            mpv::NamedCommand::PlaylistShuffle
        } else {
            mpv::NamedCommand::PlaylistUnshuffle
        };
        self.mpv.command(cmd).await?;
        Ok(self.mpv.set_property("shuffle", shuffle).await?)
    }

    async fn metadata(&self) -> fdo::Result<Metadata> {
        Ok(self.state.read().await.metadata())
    }

    async fn volume(&self) -> fdo::Result<Volume> {
        Ok(self.state.read().await.volume())
    }

    async fn set_volume(&self, volume: Volume) -> zbus::Result<()> {
        // The spec says negative values should set the volume to 0.
        let volume = volume.max(0.0) * 100.0;
        Ok(self.mpv.set_property("volume", volume).await?)
    }

    async fn position(&self) -> fdo::Result<Time> {
        match self.mpv.get_property::<mpv::Seconds>("playback-time").await {
            Ok(position) => Ok(position.into()),
            // Nothing is loaded.
            Err(e) if e.is_property_unavailable() => Ok(Time::ZERO),
            Err(e) => Err(e.into()),
        }
    }

    async fn minimum_rate(&self) -> fdo::Result<PlaybackRate> {
        Ok(0.01)
    }

    async fn maximum_rate(&self) -> fdo::Result<PlaybackRate> {
        Ok(100.0)
    }

    async fn can_go_next(&self) -> fdo::Result<bool> {
        Ok(self.state.read().await.playlist_has_next())
    }

    async fn can_go_previous(&self) -> fdo::Result<bool> {
        Ok(self.state.read().await.playlist_has_previous())
    }

    async fn can_play(&self) -> fdo::Result<bool> {
        Ok(self.state.read().await.playlist_entry_id.is_some())
    }

    async fn can_pause(&self) -> fdo::Result<bool> {
        Ok(self.state.read().await.playlist_entry_id.is_some())
    }

    async fn can_seek(&self) -> fdo::Result<bool> {
        Ok(self.state.read().await.seekable)
    }

    async fn can_control(&self) -> fdo::Result<bool> {
        Ok(true)
    }
}

impl super::state::State {
    pub(super) fn playlist_has_next(&self) -> bool {
        self.playlist_current_pos
            .and_then(|x| x.checked_add(1))
            .zip(self.playlist_count)
            .is_some_and(|(current, count)| current < count)
    }

    pub(super) fn playlist_has_previous(&self) -> bool {
        self.playlist_current_pos.is_some_and(|current| 0 < current)
    }

    pub(super) fn playback_status(&self) -> PlaybackStatus {
        if self.idle_active || self.eof_reached {
            PlaybackStatus::Stopped
        } else if self.pause {
            PlaybackStatus::Paused
        } else {
            PlaybackStatus::Playing
        }
    }

    pub(super) fn loop_status(&self) -> LoopStatus {
        if self.loop_file {
            LoopStatus::Track
        } else if self.loop_playlist {
            LoopStatus::Playlist
        } else {
            LoopStatus::None
        }
    }

    pub(super) fn metadata(&self) -> Metadata {
        let track_id = ObjectPath::from_string_unchecked({
            let Some(playlist_entry_id) = self.playlist_entry_id else {
                return MetadataBuilder::default()
                    .trackid(ObjectPath::from_string_unchecked(
                        "/org/mpris/MediaPlayer2/TrackList/NoTrack".into(),
                    ))
                    .build();
            };
            format!("/io/mpv/playlist_entry_id/{playlist_entry_id}")
        });
        let url = match (&self.path, &self.working_directory) {
            (Some(mpv::Path::Url(url)), _) => Some(url.clone()),
            (Some(mpv::Path::Path(path)), working_directory) => {
                let path = if let Some(working_directory) = working_directory {
                    Cow::Owned(working_directory.join(path))
                } else {
                    Cow::Borrowed(path.as_path())
                };
                Url::from_file_path(path).ok()
            }
            _ => None,
        };
        let mut metadata = MetadataBuilder::default()
            .trackid(track_id)
            .length(self.duration.into())
            .title(self.media_title.to_owned())
            .build();
        metadata.set_art_url(self.art_url.clone());
        metadata.set_url(url);
        for (k, v) in &self.metadata {
            use crate::mpv::MetadataKey::*;
            let integer = |s: &str| s.split_once('/').map(|(s, _)| s).unwrap_or(s).parse().ok();
            match (k, v) {
                (Album, v) => metadata.set_album(v.into()),
                (AlbumArtist, v) => metadata.set_album_artist([v].into()),
                (Artist, v) => metadata.set_artist([v].into()),
                (Bpm, v) => metadata.set_audio_bpm(integer(v)),
                (Comment, v) => metadata.set_comment([v].into()),
                (Composer, v) => metadata.set_composer([v].into()),
                (Disc, v) => metadata.set_disc_number(integer(v)),
                (Genre, v) => metadata.set_genre([v].into()),
                (Lyricist, v) => metadata.set_lyricist([v].into()),
                (Track, v) => metadata.set_track_number(integer(v)),
                (Other(k), v) if k.to_ascii_lowercase().starts_with("lyrics") => {
                    metadata.set_lyrics(v.into());
                }
                _ => (),
            }
        }
        metadata
    }

    pub(super) fn volume(&self) -> Volume {
        self.volume as Volume / 100.0
    }
}

/// What changed when [`Player::update`](super::Player::update) replaced the state.
#[derive(Default)]
pub(crate) struct Changes {
    /// MPRIS properties to send in `PropertiesChanged`.
    pub(crate) properties: Vec<Property>,
    /// Embedded art to extract: the file and its stream index.
    pub(crate) embedded_art: Option<(PathBuf, Option<u64>)>,
}

#[derive(Clone, Copy)]
struct Snapshot {
    fullscreen: bool,
    can_play: bool,
    seekable: bool,
    can_go_next: bool,
    can_go_previous: bool,
    playback_status: PlaybackStatus,
    loop_status: LoopStatus,
    speed: f64,
    shuffle: bool,
    volume: f64,
}

impl Snapshot {
    fn of(state: &State) -> Self {
        Self {
            fullscreen: state.fullscreen,
            can_play: state.playlist_entry_id.is_some(),
            seekable: state.seekable,
            can_go_next: state.playlist_has_next(),
            can_go_previous: state.playlist_has_previous(),
            playback_status: state.playback_status(),
            loop_status: state.loop_status(),
            speed: state.speed,
            shuffle: state.shuffle,
            volume: state.volume,
        }
    }
}

impl super::Player {
    /// Mutates the state in place and returns what changed.
    pub(crate) async fn update(&self, f: impl FnOnce(&mut StateUpdater<'_>)) -> Changes {
        use Property as P;

        let mut changes = Changes::default();
        let mut state = self.state.write().await;
        let old = Snapshot::of(&state);

        let mut updater = StateUpdater {
            state: &mut state,
            dirty: Dirty::default(),
        };
        f(&mut updater);
        let mut dirty = updater.dirty;
        let new = Snapshot::of(&state);

        if dirty.art {
            let art = art::find(&state.track_list, &state.path, &state.working_directory);
            if art != state.art {
                match &art {
                    Some(art::Track::Embedded(path, index)) => {
                        changes.embedded_art = Some((path.clone(), *index));
                    }
                    Some(art::Track::External(url)) => {
                        dirty.metadata |= replace_if_neq(&mut state.art_url, Some(url.clone()));
                    }
                    None => (),
                }
                state.art = art;
            }
        }

        let properties = &mut changes.properties;
        if new.fullscreen != old.fullscreen {
            properties.push(P::Fullscreen(new.fullscreen));
        }
        if new.can_play != old.can_play {
            properties.push(P::CanPlay(new.can_play));
            properties.push(P::CanPause(new.can_play));
        }
        if new.seekable != old.seekable {
            properties.push(P::CanSeek(new.seekable));
        }
        if new.can_go_next != old.can_go_next {
            properties.push(P::CanGoNext(new.can_go_next));
        }
        if new.can_go_previous != old.can_go_previous {
            properties.push(P::CanGoPrevious(new.can_go_previous));
        }
        if new.playback_status != old.playback_status {
            properties.push(P::PlaybackStatus(new.playback_status));
        }
        if new.loop_status != old.loop_status {
            properties.push(P::LoopStatus(new.loop_status));
        }
        if new.speed != old.speed {
            properties.push(P::Rate(new.speed));
        }
        if new.shuffle != old.shuffle {
            properties.push(P::Shuffle(new.shuffle));
        }
        if new.volume != old.volume {
            properties.push(P::Volume(state.volume()));
        }
        if dirty.metadata {
            // Sent with its value: the spec requires it, and clients that cache
            // properties (e.g. `playerctl --follow`) don't refetch invalidated ones.
            properties.push(P::Metadata(state.metadata()));
        }
        changes
    }
}

impl From<Time> for mpv::Seconds {
    fn from(time: Time) -> Self {
        Self::from(time.as_micros() as f64 / 1_000_000.0)
    }
}

impl From<mpv::Seconds> for Time {
    fn from(time: mpv::Seconds) -> Self {
        Self::from_micros((f64::from(time) * 1_000_000.0) as i64)
    }
}
