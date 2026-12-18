//! 导出视频的 FFmpeg 状态查询与编码器能力探测。

use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

use serde::Serialize;

use crate::error::CommandResult;

// Windows 子进程启动标志：探测期间不弹出控制台窗口。
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 单次 ffmpeg 调用的等待上限：正常探测数百毫秒内完成；挂死（损坏的可执行
/// 文件、被安全软件拦截、GPU 驱动卡死）按不可用处理，不能无限等待。
const FFMPEG_TIMEOUT: Duration = Duration::from_secs(10);

/// Windows 下隐藏子进程控制台窗口；其他平台无事可做。
#[cfg(windows)]
fn hide_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_window(_command: &mut Command) {}

/// 等待子进程退出；超时后强制结束并返回 None，保证探测不会无限等待。
fn wait_with_timeout(child: &mut Child, timeout: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(40)),
            Err(_) => return None,
        }
    }
}

/// 从设置读取 ffmpeg 与 danser 手动路径；设置读取失败按未配置处理。
fn saved_tool_paths(core: &crate::Core) -> (Option<String>, Option<String>) {
    core.store
        .settings_snapshot()
        .ok()
        .map(|settings| {
            (
                settings.ffmpeg_executable_path,
                settings.danser_executable_path,
            )
        })
        .unwrap_or((None, None))
}

/// 当前生效的 FFmpeg：手动路径 > PATH > danser 发行包（复用 danser 模块解析）。
fn resolved_ffmpeg_path(core: &crate::Core) -> Option<PathBuf> {
    let (ffmpeg, danser) = saved_tool_paths(core);
    crate::features::danser::resolve_ffmpeg_path(ffmpeg.as_deref(), danser.as_deref())
}

/// 设置页展示用：当前生效的 FFmpeg（路径 + 版本 + 来源）。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FfmpegStatus {
    pub path: Option<String>,
    pub version: Option<String>,
    /// "manual" | "path" | "danser" | ""（未找到）。
    pub source: &'static str,
}

/// 服务入口：查询当前生效的 FFmpeg（路径、版本与来源）。
pub fn ffmpeg_status(core: &crate::Core) -> FfmpegStatus {
    let (manual, danser) = saved_tool_paths(core);
    ffmpeg_status_from(manual.as_deref(), danser.as_deref())
}

fn ffmpeg_status_from(manual: Option<&str>, danser: Option<&str>) -> FfmpegStatus {
    let mut source = "";
    let path = if let Some(m) = manual.filter(|m| Path::new(m).is_file()) {
        source = "manual";
        Some(PathBuf::from(m))
    } else if let Some(p) = crate::infrastructure::platform::find_in_path("ffmpeg")
        .or_else(|| crate::infrastructure::platform::find_in_path("ffmpeg.exe"))
    {
        source = "path";
        Some(p)
    } else {
        crate::features::danser::resolve_ffmpeg_path(None, danser).inspect(|_| source = "danser")
    };
    let version = path.as_ref().and_then(|p| ffmpeg_version_line(p));
    FfmpegStatus {
        path: path.map(|p| p.display().to_string()),
        version,
        source,
    }
}

/// `ffmpeg -version` 的首行输出；启动失败、超时或非零退出时返回 None。
fn ffmpeg_version_line(ffmpeg: &Path) -> Option<String> {
    let mut command = Command::new(ffmpeg);
    command
        .arg("-version")
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    hide_window(&mut command);
    let mut child = command.spawn().ok()?;
    let status = wait_with_timeout(&mut child, FFMPEG_TIMEOUT)?;
    let mut stdout = child.stdout.take()?;
    let mut bytes = Vec::new();
    stdout.read_to_end(&mut bytes).ok()?;
    if !status.success() {
        return None;
    }
    String::from_utf8_lossy(&bytes)
        .lines()
        .next()
        .map(String::from)
}

/// 单个编码器的探测结果。`id` 是前端提交的 encoder 名，`codec` 是
/// ffmpeg 的 codec 名，`hardware` 标记是否需要对应显卡/驱动。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EncoderCapability {
    pub id: &'static str,
    pub codec: &'static str,
    pub media: &'static str,
    pub hardware: bool,
    pub available: bool,
}

/// 导出编码能力集合：前端据此禁用不可用项，并自动识别 HEVC 是否
/// 可用（libx265 软件编码或 hevc_nvenc 硬件编码任一即可）。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EncoderProbe {
    pub ffmpeg_available: bool,
    pub hevc_available: bool,
    /// 任一 NVENC 编码器可用（h264_nvenc 或 hevc_nvenc）。
    pub nvenc_available: bool,
    pub encoders: Vec<EncoderCapability>,
}

/// 编码器探测缓存（FFmpeg 路径变化时失效；微型编码测试有 GPU 初始化
/// 开销，不值得每次打开导出弹窗都重跑）。
static ENCODER_PROBE_CACHE: LazyLock<Mutex<Option<(String, EncoderProbe)>>> =
    LazyLock::new(|| Mutex::new(None));

/// 服务入口：导出弹窗的编码器能力集合（结果按 FFmpeg 路径缓存）。
/// 找不到 FFmpeg 时返回全不可用的探测结果而不是报错。
pub fn probe_encoders(core: &crate::Core) -> CommandResult<EncoderProbe> {
    let Some(path) = resolved_ffmpeg_path(core) else {
        return Ok(empty_encoder_probe());
    };
    Ok(cached_encoder_probe(&path))
}

fn cached_encoder_probe(ffmpeg: &Path) -> EncoderProbe {
    let key = ffmpeg.display().to_string();
    if let Some((cached, probe)) = ENCODER_PROBE_CACHE.lock().unwrap().as_ref()
        && *cached == key
    {
        return probe.clone();
    }
    let probe = run_encoder_probe(ffmpeg);
    *ENCODER_PROBE_CACHE.lock().unwrap() = Some((key, probe.clone()));
    probe
}

fn empty_encoder_probe() -> EncoderProbe {
    EncoderProbe {
        ffmpeg_available: false,
        hevc_available: false,
        nvenc_available: false,
        encoders: encoder_candidates()
            .into_iter()
            .map(|(id, codec, media, hardware)| EncoderCapability {
                id,
                codec,
                media,
                hardware,
                available: false,
            })
            .collect(),
    }
}

fn encoder_candidates() -> [(&'static str, &'static str, &'static str, bool); 4] {
    [
        ("x264", "libx264", "h264", false),
        ("x265", "libx265", "hevc", false),
        ("nvenc", "h264_nvenc", "h264", true),
        ("hevc_nvenc", "hevc_nvenc", "hevc", true),
    ]
}

/// 对每个候选编码器做一次 1 帧 256×256 的微型编码；编码器不存在或
/// 硬件/驱动不可用时 ffmpeg 非零退出。libx265 的版权提示走 stderr，
/// 不影响成功判定。四个探测并发执行（尤其 HEVC 与 NVENC 同时测），
/// 避免打开导出弹窗时串行等待 4 次 ffmpeg 启动。
fn run_encoder_probe(ffmpeg: &Path) -> EncoderProbe {
    let candidates = encoder_candidates();
    let availability: Vec<bool> = std::thread::scope(|scope| {
        let handles: Vec<_> = candidates
            .iter()
            .map(|(_, codec, _, _)| {
                let codec = *codec;
                scope.spawn(move || encoder_works(ffmpeg, codec))
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap_or(false))
            .collect()
    });
    let encoders: Vec<EncoderCapability> = candidates
        .into_iter()
        .zip(availability)
        .map(
            |((id, codec, media, hardware), available)| EncoderCapability {
                id,
                codec,
                media,
                hardware,
                available,
            },
        )
        .collect();
    EncoderProbe {
        ffmpeg_available: true,
        hevc_available: encoders.iter().any(|e| e.media == "hevc" && e.available),
        nvenc_available: encoders.iter().any(|e| e.hardware && e.available),
        encoders,
    }
}

fn encoder_works(ffmpeg: &Path, codec: &str) -> bool {
    let mut command = Command::new(ffmpeg);
    command
        .args([
            "-hide_banner",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "nullsrc=s=256x256:d=0.04",
            "-frames:v",
            "1",
            "-c:v",
            codec,
            "-f",
            "null",
            "-",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    hide_window(&mut command);
    command
        .spawn()
        .ok()
        .and_then(|mut child| wait_with_timeout(&mut child, FFMPEG_TIMEOUT))
        .is_some_and(|status| status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_probe_marks_all_candidates_unavailable() {
        let probe = empty_encoder_probe();
        assert!(!probe.ffmpeg_available);
        assert!(!probe.hevc_available);
        assert!(!probe.nvenc_available);
        let candidates = encoder_candidates();
        assert_eq!(probe.encoders.len(), candidates.len());
        for (capability, (id, codec, media, hardware)) in
            probe.encoders.iter().zip(candidates.iter())
        {
            assert_eq!(capability.id, *id);
            assert_eq!(capability.codec, *codec);
            assert_eq!(capability.media, *media);
            assert_eq!(capability.hardware, *hardware);
            assert!(!capability.available);
        }
    }

    #[test]
    fn candidate_table_flags_hevc_and_hardware_entries() {
        let candidates = encoder_candidates();
        assert!(
            candidates
                .iter()
                .any(|(id, _, media, hardware)| *id == "x265" && *media == "hevc" && !hardware)
        );
        assert!(
            candidates
                .iter()
                .any(|(id, _, media, hardware)| *id == "hevc_nvenc"
                    && *media == "hevc"
                    && *hardware)
        );
    }

    fn exit_command(code: i32) -> Command {
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("cmd");
            command.args(["/c", "exit", &code.to_string()]);
            command
        };
        #[cfg(not(windows))]
        let mut command = {
            let mut command = Command::new("sh");
            command.args(["-c", &format!("exit {code}")]);
            command
        };
        hide_window(&mut command);
        command
    }

    fn hung_command() -> Command {
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("ping.exe");
            command
                .args(["-n", "30", "127.0.0.1"])
                .stdout(std::process::Stdio::null());
            command
        };
        #[cfg(not(windows))]
        let mut command = {
            let mut command = Command::new("sleep");
            command.arg("30");
            command
        };
        hide_window(&mut command);
        command
    }

    #[test]
    fn wait_reports_exit_status_of_a_fast_child() {
        let mut child = exit_command(0).spawn().unwrap();
        assert!(
            wait_with_timeout(&mut child, Duration::from_secs(5))
                .is_some_and(|status| status.success())
        );
        let mut child = exit_command(3).spawn().unwrap();
        assert!(
            wait_with_timeout(&mut child, Duration::from_secs(5))
                .is_some_and(|status| !status.success())
        );
    }

    #[test]
    fn wait_kills_a_hung_child_instead_of_waiting_forever() {
        let started = Instant::now();
        let mut child = hung_command().spawn().unwrap();
        assert_eq!(
            wait_with_timeout(&mut child, Duration::from_millis(200)),
            None
        );
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn manual_setting_that_exists_wins_and_reports_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let manual = dir.path().join("ffmpeg-under-test.bin");
        std::fs::write(&manual, b"not an executable").unwrap();
        let status = ffmpeg_status_from(manual.to_str(), None);
        assert_eq!(status.source, "manual");
        assert_eq!(status.path.as_deref(), Some(manual.to_str().unwrap()));
        // 伪可执行文件无法运行，版本探测安静失败而不是挂起。
        assert_eq!(status.version, None);
    }

    #[test]
    fn probing_a_broken_ffmpeg_reports_unavailable_codecs() {
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join(if cfg!(windows) {
            "ffmpeg.exe"
        } else {
            "ffmpeg"
        });
        std::fs::write(&fake, b"not an executable").unwrap();
        let first = cached_encoder_probe(&fake);
        assert!(first.ffmpeg_available);
        assert!(first.encoders.iter().all(|encoder| !encoder.available));
        assert!(!first.hevc_available);
        assert!(!first.nvenc_available);
        // 同一路径第二次探测命中缓存，结果一致。
        let second = cached_encoder_probe(&fake);
        assert_eq!(first.encoders, second.encoders);
    }
}
