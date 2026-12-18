//! Account domain: OAuth credentials, token lifecycle, and settings.

pub mod avatar_cache;
pub mod credentials;
pub mod oauth;
pub mod service;
pub mod token;

pub use avatar_cache::AvatarCache;
pub use credentials::CredentialStore;
// 令牌刷新是所有需要认证的域共用的能力，因此单独以 `pub` 暴露。
pub use token::ensure_access_token;
// 账号服务函数同时供宿主命令层与 HTTP 接口调用。
pub use service::*;

/// 进行中的一次 OAuth 授权流程：`state` 为随授权请求发送的 OAuth state 参数，
/// `cancel` 用于中止仍在等待回调的登录任务。
#[derive(Default)]
pub struct OAuthRuntime {
    pub cancel: Option<tokio::sync::oneshot::Sender<()>>,
    pub state: Option<String>,
}
