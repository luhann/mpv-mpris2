use crate::mpv::{self, Mpv};
use futures_concurrency::future::TryJoin;
use std::{collections::BTreeMap, path::PathBuf};
use strum::IntoEnumIterator;
use url::Url;
use zruntime::lock::RwLock;

#[derive(Debug, Default)]
pub(crate) struct State {
    pub(crate) fullscreen: bool,
    pub(crate) playlist_entry_id: Option<i64>,
    pub(crate) playlist_current_pos: Option<u64>,
    pub(crate) playlist_count: Option<u64>,
    pub(crate) seekable: bool,
    pub(crate) idle_active: bool,
    pub(crate) eof_reached: bool,
    pub(crate) pause: bool,
    pub(crate) loop_file: bool,
    pub(crate) loop_playlist: bool,
    pub(crate) speed: f64,
    pub(crate) shuffle: bool,
    pub(crate) volume: f64,
    pub(crate) duration: mpv::Seconds,
    pub(crate) media_title: String,
    pub(crate) metadata: BTreeMap<mpv::MetadataKey, String>,
    pub(crate) path: Option<mpv::Path>,
    pub(crate) working_directory: Option<PathBuf>,
    pub(crate) art_url: Option<Url>,
    pub(crate) track_list: Vec<mpv::Track>,
    pub(super) art: Option<super::art::Track>,
}

impl super::Player {
    pub(crate) async fn new(mpv: Mpv) -> Result<Self, mpv::Error> {
        // Observe every property `StateUpdater::change` handles. mpv sends each
        // one's current value as a property-change event, which `main_loop` applies.
        mpv::KnownPropertyName::iter()
            .map(|name| mpv.observe_property(name))
            .collect::<Vec<_>>()
            .try_join()
            .await?;
        let state = RwLock::new(State::default());
        Ok(Self { state, mpv })
    }
}

#[derive(Default)]
pub(super) struct Dirty {
    pub(super) metadata: bool,
    pub(super) art: bool,
}

pub(crate) struct StateUpdater<'a> {
    pub(super) state: &'a mut State,
    pub(super) dirty: Dirty,
}

pub(super) fn replace_if_neq<T: PartialEq>(slot: &mut T, value: T) -> bool {
    if *slot != value {
        *slot = value;
        true
    } else {
        false
    }
}

impl StateUpdater<'_> {
    pub(crate) fn start_file(&mut self, playlist_entry_id: i64) {
        self.dirty.metadata |= replace_if_neq(&mut self.state.art_url, None);
        self.dirty.metadata |=
            replace_if_neq(&mut self.state.playlist_entry_id, Some(playlist_entry_id));
        self.state.track_list.clear();
        self.state.art = None;
    }

    pub(crate) fn end_file(&mut self) {
        self.dirty.metadata |= replace_if_neq(&mut self.state.playlist_entry_id, None);
    }

    pub(crate) fn set_art_url(&mut self, url: Option<Url>) {
        self.dirty.metadata |= replace_if_neq(&mut self.state.art_url, url);
    }

    pub(crate) fn change(&mut self, property: mpv::KnownProperty) {
        use mpv::KnownProperty;
        match property {
            KnownProperty::Fullscreen { data } => {
                self.state.fullscreen = data.unwrap_or_default();
            }
            KnownProperty::PlaylistCurrentPos { data } => {
                // Negative means there is no current entry.
                self.state.playlist_current_pos = data.and_then(|pos| u64::try_from(pos).ok());
            }
            KnownProperty::PlaylistCount { data } => {
                self.state.playlist_count = data;
            }
            KnownProperty::Seekable { data } => {
                self.state.seekable = data.unwrap_or_default();
            }
            KnownProperty::IdleActive { data } => {
                self.state.idle_active = data.unwrap_or_default();
            }
            KnownProperty::EofReached { data } => {
                self.state.eof_reached = data.unwrap_or_default();
            }
            KnownProperty::Pause { data } => {
                self.state.pause = data.unwrap_or_default();
            }
            KnownProperty::LoopFile { data } => {
                self.state.loop_file = data.is_some_and(bool::from);
            }
            KnownProperty::LoopPlaylist { data } => {
                self.state.loop_playlist = data.is_some_and(bool::from);
            }
            KnownProperty::Speed { data } => {
                self.state.speed = data.unwrap_or_default();
            }
            KnownProperty::Shuffle { data } => {
                self.state.shuffle = data.unwrap_or_default();
            }
            KnownProperty::Volume { data } => {
                self.state.volume = data.unwrap_or_default();
            }
            KnownProperty::Duration { data } => {
                self.dirty.metadata |=
                    replace_if_neq(&mut self.state.duration, data.unwrap_or_default());
            }
            KnownProperty::MediaTitle { data } => {
                self.dirty.metadata |=
                    replace_if_neq(&mut self.state.media_title, data.unwrap_or_default());
            }
            KnownProperty::Metadata { data } => {
                self.dirty.metadata |=
                    replace_if_neq(&mut self.state.metadata, data.unwrap_or_default());
            }
            KnownProperty::TrackList { data } => {
                self.state.track_list = data.unwrap_or_default();
                self.dirty.art = true;
            }
            KnownProperty::Path { data } => {
                if replace_if_neq(&mut self.state.path, data) {
                    self.dirty.metadata = true;
                    self.dirty.art = true;
                }
            }
            KnownProperty::WorkingDirectory { data } => {
                if replace_if_neq(&mut self.state.working_directory, data) {
                    self.dirty.metadata = true;
                    self.dirty.art = true;
                }
            }
        }
    }
}
