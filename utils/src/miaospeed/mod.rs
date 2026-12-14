//! Defines Miaospeed messages, request signing, and backend transports.

pub mod reverse;
pub mod reverse_pool;
pub mod signature;
pub mod transport;
pub mod types;

pub use reverse::{
    DEFAULT_REVERSE_HEARTBEAT_SECS, ReverseAck, ReverseDecodeError, ReverseError, ReverseFrame, ReverseHello,
    ReverseScale, ReverseScaleAck, ReverseSigner,
};
pub use reverse_pool::{
    ReverseEndpoint, ReverseEndpointConfig, ReverseHandshake, ReversePool, ReversePoolError, ReverseSupervisor,
    SessionFrame, SessionLease, global_pool, global_supervisor,
};
pub use signature::{DEFAULT_BUILD_TOKEN, hash_ms, sign_request};
pub use transport::{
    MiaoSpeedEndpoint, MiaoSpeedReverseTransport, MiaoSpeedTlsConfig, MiaoSpeedTransport, MiaoSpeedWsTransport,
    SocketFrame, SslContextSpec, SslParam, TaskSocket, create_miaospeed_transport, default_user_agent,
    is_local_address,
};
pub use types::{
    EXTRA_MIN_API_VERSION, MatrixResponse, MiaoSpeedSchemeData, MihomoDnsInjector, ProxyInfo, Script, ScriptType,
    SlaveEntrySlot, SlaveRequest, SlaveRequestBasics, SlaveRequestConfigs, SlaveRequestMatrixEntry,
    SlaveRequestMatrixType, SlaveRequestNode, SlaveRequestOptions, SlaveResponse, SlaveTask, SslType, VendorType,
    VersionPatch, canonical_extra,
};
