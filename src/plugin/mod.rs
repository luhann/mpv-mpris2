use crate::mpv::{self, Mpv};
use futures_concurrency::stream::Merge;
use futures_lite::prelude::*;
use mpris_server::Signal;
use std::pin::pin;
use tempfile::NamedTempFile;
use url::Url;
use zruntime::{LocalRuntime, lock::RwLock};

pub(crate) mod args;
mod art;
mod mpris;
mod state;

pub(crate) struct Player {
    state: RwLock<state::State>,
    mpv: Mpv,
}

pub(crate) async fn main_loop(
    runtime: &LocalRuntime,
    server: mpris_server::Server<Player>,
    events: async_channel::Receiver<Vec<mpv::Event>>,
) -> anyhow::Result<()> {
    enum LoopEvent {
        MpvEvents(Vec<mpv::Event>),
        ArtFile(NamedTempFile),
    }
    let (mut art, art_files) = art::State::new();
    let mut events = pin!({
        let events = events.map(LoopEvent::MpvEvents);
        let art_files = art_files.map(LoopEvent::ArtFile);
        (events, art_files).merge()
    });
    while let Some(loop_event) = events.next().await {
        if let LoopEvent::MpvEvents(events) = &loop_event
            && events.iter().any(|e| matches!(e, mpv::Event::Shutdown))
        {
            return Ok(());
        }
        let mut seeked = None;
        let changes = server
            .imp()
            .update(|state| match loop_event {
                LoopEvent::MpvEvents(events) => {
                    use mpv::{Event, Property};
                    for event in events {
                        match event {
                            Event::StartFile { playlist_entry_id } => {
                                state.start_file(playlist_entry_id);
                                art.clear();
                            }
                            Event::EndFile => {
                                state.end_file();
                            }
                            Event::PropertyChange(Property::Known(property)) => {
                                state.change(property);
                            }
                            // Every observed property is a `KnownProperty`, so this
                            // means its value didn't match the expected type.
                            Event::PropertyChange(Property::Unknown { name, data }) => {
                                tracing::error!(%name, %data, "Failed to parse property change");
                            }
                            Event::Seeked { playback_time } => {
                                seeked = Some(playback_time);
                            }
                            _ => (),
                        }
                    }
                }
                LoopEvent::ArtFile(file) => {
                    state.set_art_url(Url::from_file_path(file.path()).ok());
                    art.set_file(file);
                }
            })
            .await;
        if let Some(playback_time) = seeked
            && let Err(e) = server
                .emit(Signal::Seeked {
                    position: playback_time.into(),
                })
                .await
        {
            tracing::error!(error = %e, "Failed to emit seeked signal");
        }
        if let Some((path, index)) = changes.embedded_art {
            art.spawn_worker(runtime, path, index);
        }
        if let Err(e) = server.properties_changed(changes.properties).await {
            tracing::error!(error = %e, "Failed to emit changes");
        }
    }
    Ok(())
}
