//! 相似谱面索引、特征查询与推荐。

pub mod dataset;
pub mod models;
pub mod query;
pub mod recommendation;
// 查询与推荐的业务编排：解析来源、准备数据集并在后台线程执行。
pub mod service;
pub mod source;

// 共享的数据集缓存运行时，由 `AppState` 持有并跨命令复用。
pub use dataset::SimilarityRuntime;
