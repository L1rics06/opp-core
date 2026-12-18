//! 音乐播放器的纯 Rust 核心：队列构建与合并、播放模式导航与播放源回退。
//! 音频解码、窗口与系统集成由宿主实现；本模块只维护队列数据与切歌逻辑。

mod catalog;
mod models;
mod queue;
#[cfg(test)]
mod tests;

pub use models::{
    Control, MusicLocation, PlayMode, PlayerState, QueuePage, QueueRequest, Track, TrackInfo,
};

use crate::features::{
    collections::CollectionEntry,
    local_analysis::{MusicAsset, MusicCandidate},
};
use catalog::build_queue;
use queue::Navigation;
use std::collections::HashMap;

/// 纯 Rust 可用的音乐播放队列：由本地候选音频构建曲目
/// （跨客户端按谱面集合合并，来源回退顺序见 [`build_queue`]），
/// 并以 `Navigation` 维护播放模式导航与前进历史。
#[derive(Default)]
pub struct MusicQueue {
    tracks: Vec<Track>,
    navigation: Navigation,
    mode: PlayMode,
    current: Option<String>,
    // 当前曲目内正在使用的播放源下标；切歌时归零。
    source: usize,
    // 最近一次构建中收藏夹未命中本地谱面的条目数。
    missing: usize,
}

impl MusicQueue {
    /// 由候选音频构建全新队列。
    pub fn build(
        candidates: Vec<MusicCandidate>,
        request: &QueueRequest,
        collection: Option<&[CollectionEntry]>,
    ) -> Self {
        let mut queue = Self::default();
        queue.rebuild(candidates, request, collection);
        queue
    }

    /// 以新的候选音频重建队列，返回收藏夹未命中本地谱面的条目数。
    ///
    /// 追加模式（`request.append`）不清空现有队列，按曲目 ID 原位合并：
    /// 已有曲目保持位置并就地更新，新曲目按标题、艺人、ID 顺序追加在队尾；
    /// 替换模式则以新结果重建队列并停止播放。
    pub fn rebuild(
        &mut self,
        candidates: Vec<MusicCandidate>,
        request: &QueueRequest,
        collection: Option<&[CollectionEntry]>,
    ) {
        let (tracks, missing) = build_queue(candidates, request, collection);
        self.missing = missing;
        self.source = 0;
        if request.append {
            let positions: HashMap<String, usize> = self
                .tracks
                .iter()
                .enumerate()
                .map(|(index, track)| (track.info.id.clone(), index))
                .collect();
            for track in tracks {
                let id = track.info.id.clone();
                if let Some(&index) = positions.get(id.as_str()) {
                    self.tracks[index] = track;
                } else {
                    self.tracks.push(track);
                }
            }
        } else {
            self.tracks = tracks;
            self.current = None;
            self.navigation.reset();
        }
    }

    /// 当前曲目。
    pub fn current(&self) -> Option<&Track> {
        let id = self.current.as_ref()?;
        self.tracks.iter().find(|track| track.info.id == *id)
    }

    /// 当前曲目内实际使用的播放源；对应播放器状态中的 `resource_id`。
    pub fn current_source(&self) -> Option<&MusicAsset> {
        self.current()
            .and_then(|track| track.assets.get(self.source))
    }

    /// 当前曲目按优先级排序的全部播放源。
    pub fn current_sources(&self) -> &[MusicAsset] {
        match self.current() {
            Some(track) => &track.assets,
            None => &[],
        }
    }

    /// 当前播放源不可用时回退到同一曲目的下一个来源；
    /// 返回 `false` 表示已无更多来源，宿主应改用 [`MusicQueue::next`] 切歌。
    pub fn fallback_source(&mut self) -> bool {
        let total = self.current().map_or(0, |track| track.assets.len());
        if self.source + 1 < total {
            self.source += 1;
            true
        } else {
            false
        }
    }

    /// 播放模式。
    pub fn mode(&self) -> PlayMode {
        self.mode
    }

    /// 切换播放模式；同时清空导航历史与洗牌袋，避免旧状态串台。
    pub fn set_mode(&mut self, mode: PlayMode) {
        if self.mode != mode {
            self.mode = mode;
            self.navigation.reset();
        }
    }

    /// 切到下一首：`ended` 表示当前曲自然播完（单曲循环时重播当前曲，
    /// 手动切歌传 `false`）。顺序模式到队尾返回 `None` 并保持原状。
    pub fn next(&mut self, ended: bool) -> Option<&Track> {
        let ids = self.track_ids();
        let mode = self.mode;
        let next = self
            .navigation
            .next(&ids, self.current.as_deref(), mode, ended)?;
        self.begin(&next)
    }

    /// 切到上一首：优先沿前进历史回退，历史耗尽时退到当前曲在队列中的前一首。
    pub fn previous(&mut self) -> Option<&Track> {
        let ids = self.track_ids();
        let previous = self.navigation.previous(&ids, self.current.as_deref())?;
        self.begin(&previous)
    }

    /// 手动选中并从头开始播放指定曲目；ID 不在队列中时不改变状态。
    pub fn select(&mut self, id: &str) -> Option<&Track> {
        if !self.tracks.iter().any(|track| track.info.id == id) {
            return None;
        }
        self.begin(id)
    }

    /// 从队列移除指定曲目，返回是否发生了移除。
    /// 移除当前曲时停在原位置的下一首（不足则最后一首），并清空导航历史。
    pub fn remove(&mut self, id: &str) -> bool {
        let Some(index) = self.tracks.iter().position(|track| track.info.id == id) else {
            return false;
        };
        let was_current = self.current.as_deref() == Some(id);
        self.tracks.remove(index);
        self.navigation.reset();
        if was_current {
            self.source = 0;
            self.current = self
                .tracks
                .get(index)
                .or_else(|| self.tracks.last())
                .map(|track| track.info.id.clone());
        }
        true
    }

    /// 清空队列并停止播放。
    pub fn clear(&mut self) {
        self.tracks.clear();
        self.current = None;
        self.source = 0;
        self.navigation.reset();
    }

    /// 队列曲目数。
    pub fn total(&self) -> usize {
        self.tracks.len()
    }

    /// 全部队列条目，已按标题、艺人、ID 稳定排序。
    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    /// 最近一次构建中收藏夹未命中本地谱面的条目数。
    pub fn missing(&self) -> usize {
        self.missing
    }

    fn track_ids(&self) -> Vec<String> {
        self.tracks
            .iter()
            .map(|track| track.info.id.clone())
            .collect()
    }

    // 切到指定曲目并从第一个播放源开始；调用方保证 ID 在队列中。
    fn begin(&mut self, id: &str) -> Option<&Track> {
        self.current = Some(id.to_owned());
        self.source = 0;
        self.current()
    }
}
