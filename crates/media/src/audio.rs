//! Audio stream identities shared by recording, editing and export.

use serde::Deserialize;

pub const GAME_AUDIO_TITLE: &str = "Game Audio";
pub const MICROPHONE_TITLE: &str = "Microphone";
pub const APPLICATION_TITLE: &str = "Application";
pub const MIX_TITLE: &str = "Game + Mic";
const GAME_APP_MIX: &str = "Game + Application";
const GAME_MIC_APP_MIX: &str = "Game + Mic + Application";

/// Stream order on disk. A three-track file can be a recording with three originals
/// or a clip with two originals and a leading mix. Never infer this from a count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioLayout {
    Silent,
    Game,
    GameMic,
    GameApp,
    GameMicApp,
    MixedGameMic,
    MixedGameApp,
    MixedGameMicApp,
}

impl AudioLayout {
    pub fn titles(self) -> &'static [&'static str] {
        match self {
            Self::Silent => &[],
            Self::Game => &[GAME_AUDIO_TITLE],
            Self::GameMic => &[GAME_AUDIO_TITLE, MICROPHONE_TITLE],
            Self::GameApp => &[GAME_AUDIO_TITLE, APPLICATION_TITLE],
            Self::GameMicApp => &[GAME_AUDIO_TITLE, MICROPHONE_TITLE, APPLICATION_TITLE],
            Self::MixedGameMic => &[MIX_TITLE, GAME_AUDIO_TITLE, MICROPHONE_TITLE],
            Self::MixedGameApp => &[GAME_APP_MIX, GAME_AUDIO_TITLE, APPLICATION_TITLE],
            Self::MixedGameMicApp => &[
                GAME_MIC_APP_MIX,
                GAME_AUDIO_TITLE,
                MICROPHONE_TITLE,
                APPLICATION_TITLE,
            ],
        }
    }

    pub fn has_mic(self) -> bool {
        self.titles().contains(&MICROPHONE_TITLE)
    }

    pub fn has_application(self) -> bool {
        self.titles().contains(&APPLICATION_TITLE)
    }

    pub fn has_mix(self) -> bool {
        matches!(
            self,
            Self::MixedGameMic | Self::MixedGameApp | Self::MixedGameMicApp
        )
    }

    /// Keep a mix already present. Adding it twice would duplicate every source.
    pub fn for_clip(self) -> Self {
        match self {
            Self::GameMic => Self::MixedGameMic,
            Self::GameApp => Self::MixedGameApp,
            Self::GameMicApp => Self::MixedGameMicApp,
            _ => self,
        }
    }

    pub(crate) fn from_tags<'a>(tags: impl Iterator<Item = &'a AudioTags>) -> Option<Self> {
        let tags: Vec<_> = tags.collect();
        // A single anonymous track is the legacy game-only recording. Never
        // apply this convention to any track in a multi-track file.
        if let [tag] = tags.as_slice() {
            if tag.names().next().is_none() {
                return Some(Self::Game);
            }
        }
        let titles = tags
            .into_iter()
            .map(AudioTags::label)
            .collect::<Option<Vec<_>>>()?;
        [
            Self::Silent,
            Self::Game,
            Self::GameMic,
            Self::GameApp,
            Self::GameMicApp,
            Self::MixedGameMic,
            Self::MixedGameApp,
            Self::MixedGameMicApp,
        ]
        .into_iter()
        .find(|audio| audio.titles() == titles)
    }
}

/// MP4 stores the title in the track's name atom. Fragmented files may expose
/// just the handler. Every identity provided must agree.
#[derive(Default, Deserialize)]
pub(crate) struct AudioTags {
    name: Option<String>,
    title: Option<String>,
    handler_name: Option<String>,
}

impl AudioTags {
    fn names(&self) -> impl Iterator<Item = &str> {
        [
            self.name.as_deref(),
            self.title.as_deref(),
            self.handler_name
                .as_deref()
                .filter(|s| *s != "SoundHandler"),
        ]
        .into_iter()
        .flatten()
    }

    fn label(&self) -> Option<&str> {
        let mut names = self.names();
        let label = names.next()?;
        names.all(|name| label == name).then_some(label)
    }
}
