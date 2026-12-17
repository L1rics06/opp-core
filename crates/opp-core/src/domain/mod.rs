//! 跨功能共享的领域模型与默认配置。

mod defaults;
mod models;
mod playlist;
mod tournament;

// 领域模型扁平导出，调用方统一经 `crate::domain::` 引用；`defaults` 仅供 `models` 内部使用。
pub use models::*;
pub use playlist::{MusicPlaylist, MusicPlaylistTrack};
pub use tournament::{
    CATEGORIES, TournamentInfo, TournamentMod, TournamentPoolRef, is_romai_pool_id, public_ip,
    source_url,
};
