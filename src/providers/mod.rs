//! Provider-neutral contract shared by catalog adapters and the audio engine.
pub mod catalog;
pub mod direct;
#[cfg(windows)]
pub mod external;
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
    ResolverMissing,
    ResolverTimeout,
    ResolverFailed,
    InvalidBufferCapacity,
    MediaPipeIdleTimeout,
    MediaPipeReadFailed,
    ResolverTransferTimeout,
    ResolverTransferIncomplete,
    ResolverConnectionLost,
    ReplayPrefixMismatch,
    ReplayPrefixIncomplete,
    ReplayMetadataMismatch,
    FaultInjectionNotReached,
    FaultInjectionFailed,
    ResolverExited(i32),
    ResolverOutputTooLarge,
    ResolverProcessControl,
    UnsupportedHeaders,
    MediaStagingFailed,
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
    pub headers: reqwest::header::HeaderMap,
}

pub trait MusicProvider {
    fn search(&mut self, query: &str) -> Result<Vec<Track>>;
}

/// Catalog-independent Stage 2. Implementations must not log stream tickets.
pub trait StreamResolver {
    fn resolve(&mut self, id: &str) -> Result<StreamTicket>;
}

impl StreamTicket {
    pub fn ensure_fresh(&self) -> Result<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| ProviderError::InvalidResponse)?
            .as_secs();
        if self
            .expires_at
            .is_some_and(|expiry| expiry <= now.saturating_add(30))
        {
            return Err(ProviderError::ExpiredTicket);
        }
        Ok(())
    }
}
