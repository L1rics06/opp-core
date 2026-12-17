//! 网易云歌单拉取。负责取回曲目列表，匹配与落库由前端与 collections 承担。

pub mod service;

pub use service::fetch_playlist;
