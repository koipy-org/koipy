//! miaospeed 协议层，对应 Python `utils/types/miaospeed.py`、
//! `bot/miaospeed/request.py` 的纯构造/签名部分与 `utils/transport.py`。
//!
//! 协议没有正式 schema，Python 源码是唯一权威；字段名与 JSON 顺序都按
//! dataclass 声明顺序逐字段复刻，不能重排。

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
