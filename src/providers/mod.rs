//! Provider-neutral contract shared by catalog adapters and the audio engine.
pub mod direct;
#[cfg(feature = "lean-provider")]
pub mod youtube;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderError {
    InvalidInput,
    Network,
    TransientNetwork,
    HttpUnauthorized,
    HttpForbidden,
    LoginRequired,
    BotVerificationRequired,
    AgeVerificationRequired,
    Unplayable,
    PlayerError,
    LiveStreamOffline,
    UnsupportedPlayerStatus,
    RateLimited,
    Upstream(u16),
    OversizedResponse,
    InvalidResponse,
    BootstrapMissing,
    ProtectedAudio,
    CipheredAudio,
    NoDirectAudio,
    CatalogIo,
    UnsupportedCatalogVersion,
    UnknownTrack,
    ExpiredTicket,
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for ProviderError {}

pub type Result<T> = std::result::Result<T, ProviderError>;

/// Deliberately no Debug implementation: a URL may contain a signed ticket.
pub struct StreamTicket {
    pub url: String,
    pub bitrate: u64,
    pub expires_at: Option<u64>,
}

pub trait MusicProvider {
    fn search(&mut self, query: &str) -> Result<Vec<Track>>;
    fn resolve(&mut self, id: &str) -> Result<StreamTicket>;
}
