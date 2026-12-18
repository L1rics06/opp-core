//! danser 纯逻辑单元测试：进度解析、偏好校验、安全命名与 `-sPatch` 生成。
use super::*;

#[test]
fn progress_parser_accepts_danser_percent_lines() {
    assert_eq!(parse_progress("Recording progress: 42%"), Some(42));
    assert_eq!(parse_progress("no progress"), None);
}

#[test]
fn preferences_reject_conflicting_mod_formats() {
    let input = DanserRenderPreferences {
        mods: "HD".into(),
        mods2: "[]".into(),
        ..Default::default()
    };
    assert!(validate_preferences(&input).is_err());
}

#[test]
fn safe_output_stem_removes_path_characters() {
    assert_eq!(safe_stem("C:\\Replays\\a:b?.osr"), "a_b");
}

#[test]
fn failure_detail_prefers_the_panic_over_a_trailing_timestamp() {
    let lines = VecDeque::from([
        "2026/08/13 17:17:57 panic: mkdir videos\\C:: invalid path".into(),
        "2026/08/13 17:17:57 goroutine 35 [running]".into(),
        "2026/08/13 17:17:57".into(),
    ]);
    assert!(failure_detail(&lines, "exit 2").contains("panic: mkdir"));
}

// Stable 任务：settings 指向解析出的 Songs/Skins 目录，用户 sPatch 叠加生效。
#[test]
fn runtime_patch_points_danser_at_the_replay_osu_installation() {
    let preferences = DanserRenderPreferences {
        settings_patch: r#"{"Graphics":{"Width":1280}}"#.into(),
        ..Default::default()
    };
    let task = DanserTask {
        id: "test".into(),
        client: LocalClient::Stable,
        replay_path: "D:\\osu!\\Replays\\play.osr".into(),
        preferences,
        stable_directories: Some((
            PathBuf::from("D:/osu!/Songs"),
            PathBuf::from("D:/osu!/Skins"),
        )),
        lazer_stage: None,
    };
    let patch: serde_json::Value = serde_json::from_str(
        &runtime_settings_patch(&task).expect("create runtime settings patch"),
    )
    .expect("parse runtime settings patch");
    assert_eq!(patch["General"]["OsuSongsDir"], "D:/osu!/Songs");
    assert_eq!(patch["General"]["OsuReplaysDir"], "D:\\osu!\\Replays");
    assert_eq!(patch["General"]["OsuSkinsDir"], "D:/osu!/Skins");
    assert_eq!(patch["Graphics"]["Width"], 1280);
    assert_eq!(patch["Recording"]["FrameWidth"], 1920);
    assert_eq!(patch["Recording"]["FPS"], 60);
    assert_eq!(patch["Recording"]["Encoder"], "libx264");
    assert_eq!(patch["Recording"]["libx264"]["CRF"], 14);
    assert_eq!(patch["Recording"]["MotionBlur"]["Enabled"], false);
}

// Lazer 任务：settings 指向执行时物化的暂存目录，忽略 stable_directories。
#[test]
fn runtime_patch_points_lazer_tasks_at_the_staged_directories() {
    let preferences = DanserRenderPreferences::default();
    let task = DanserTask {
        id: "test".into(),
        client: LocalClient::Lazer,
        replay_path: "/home/user/.local/share/osu/replays/play.osr".into(),
        preferences,
        stable_directories: Some((
            PathBuf::from("D:/osu!/Songs"),
            PathBuf::from("D:/osu!/Skins"),
        )),
        lazer_stage: Some(DanserLazerStage {
            songs_dir: std::path::PathBuf::from("/cache/materialized-sets/set-abc"),
            skins_root: std::path::PathBuf::from("/cache/danser-stage/Skins"),
        }),
    };
    let patch: serde_json::Value = serde_json::from_str(
        &runtime_settings_patch(&task).expect("create runtime settings patch"),
    )
    .expect("parse runtime settings patch");
    assert_eq!(
        patch["General"]["OsuSongsDir"],
        "/cache/materialized-sets/set-abc"
    );
    assert_eq!(patch["General"]["OsuSkinsDir"], "/cache/danser-stage/Skins");
}

// 质量键名随编码器变化（CQ/Quality/CRF），运动模糊混合帧数按超采样倍率推导。
#[test]
fn runtime_patch_uses_encoder_specific_quality_and_motion_blur() {
    let preferences = DanserRenderPreferences {
        encoder: "h264_nvenc".into(),
        quality: 20,
        motion_blur: true,
        motion_blur_oversample: 8,
        ..Default::default()
    };
    let task = DanserTask {
        id: "test".into(),
        client: LocalClient::Stable,
        replay_path: "D:\\osu!\\Replays\\play.osr".into(),
        preferences,
        stable_directories: Some((
            PathBuf::from("D:/osu!/Songs"),
            PathBuf::from("D:/osu!/Skins"),
        )),
        lazer_stage: None,
    };
    let patch: serde_json::Value = serde_json::from_str(
        &runtime_settings_patch(&task).expect("create runtime settings patch"),
    )
    .expect("parse runtime settings patch");
    assert_eq!(patch["Recording"]["h264_nvenc"]["CQ"], 20);
    assert_eq!(patch["Recording"]["MotionBlur"]["Enabled"], true);
    assert_eq!(patch["Recording"]["MotionBlur"]["BlendFrames"], 12);
}

// profile 名保留合法空格与默认（空白未选择），拒绝路径分隔符、.. 与盘符冒号。
#[test]
fn profile_names_keep_spaces_and_defaults_but_reject_path_like_values() {
    assert!(valid_profile_name("  ").unwrap().is_none());
    assert_eq!(
        valid_profile_name(" my profile ").unwrap().as_deref(),
        Some("my profile")
    );
    assert_eq!(
        valid_profile_name("default").unwrap().as_deref(),
        Some("default")
    );
    for invalid in [
        "../evil",
        "a/b",
        "a\\b",
        "c:profile",
        "..",
        ".",
        "a..b",
        "a\u{7}b",
    ] {
        assert!(
            valid_profile_name(invalid).is_err(),
            "rejected: {invalid:?}"
        );
    }
}

// 取消标记取出即清除：同一任务不会被重复消费，也不会残留登记。
#[test]
fn cancellation_flag_is_consumed_exactly_once() {
    let runtime = DanserRuntime::default();
    runtime
        .cancelled
        .lock()
        .expect("lock cancelled set")
        .insert("task".into());
    assert!(take_cancelled(&runtime, "task"));
    assert!(!take_cancelled(&runtime, "task"));
    assert!(!take_cancelled(&runtime, "other"));
}

// 配置目录内的符号链接一律视为 profile 缺失，防止读越界到目录之外。
#[cfg(unix)]
#[test]
fn profile_reads_skip_symlinks_even_when_the_target_exists() {
    let directory = tempfile::tempdir().expect("temp directory");
    let outside = tempfile::tempdir().expect("temp directory");
    std::fs::write(outside.path().join("secret.json"), b"{}").expect("write outside file");
    std::os::unix::fs::symlink(
        outside.path().join("secret.json"),
        directory.path().join("linked.json"),
    )
    .expect("create symlink");
    assert!(read_profile_value(&directory.path().join("linked.json")).is_none());
    std::fs::write(directory.path().join("regular.json"), b"{}").expect("write regular profile");
    assert!(read_profile_value(&directory.path().join("regular.json")).is_some());
}

#[cfg(windows)]
fn arguments_task(preferences: DanserRenderPreferences) -> DanserTask {
    DanserTask {
        id: "args".into(),
        client: LocalClient::Stable,
        replay_path: "D:\\osu!\\Replays\\play.osr".into(),
        preferences,
        stable_directories: Some((
            PathBuf::from("D:/osu!/Songs"),
            PathBuf::from("D:/osu!/Skins"),
        )),
        lazer_stage: None,
    }
}

// Windows：合法 profile 名原样传入 -settings，含空格也保留。
#[cfg(windows)]
#[test]
fn windows_arguments_pass_the_profile_name_verbatim() {
    let task = arguments_task(DanserRenderPreferences {
        settings_profile: "tournament 2024".into(),
        ..Default::default()
    });
    let args = build_arguments(&task, Path::new("out.mp4")).expect("build arguments");
    assert!(args.contains(&"-settings=tournament 2024".to_string()));
}

// Windows：带路径、盘符的 profile 名在组装参数时直接报错，不会传给 danser。
#[cfg(windows)]
#[test]
fn windows_arguments_reject_path_like_profile_names() {
    for invalid in ["../evil", "a/b", "a\\b", "c:stream"] {
        let task = arguments_task(DanserRenderPreferences {
            settings_profile: invalid.into(),
            ..Default::default()
        });
        assert!(
            build_arguments(&task, Path::new("out.mp4")).is_err(),
            "rejected: {invalid:?}"
        );
    }
}

// 发行包自带的 ffmpeg/ 子目录同样视为可用。
#[test]
fn detects_ffmpeg_in_the_danser_distribution_subdirectory() {
    let directory = tempfile::tempdir().expect("temp directory");
    let executable = directory.path().join("danser-cli.exe");
    std::fs::write(&executable, []).expect("create danser executable");
    std::fs::create_dir(directory.path().join("ffmpeg")).expect("create ffmpeg directory");
    std::fs::write(directory.path().join("ffmpeg").join("ffmpeg.exe"), [])
        .expect("create ffmpeg executable");
    assert!(ffmpeg_available(&executable));
}

#[test]
fn external_replay_uses_configured_directories_instead_of_its_parent() {
    let task = DanserTask {
        id: "external".into(),
        client: LocalClient::Stable,
        replay_path: "/downloads/player replay.osr".into(),
        preferences: DanserRenderPreferences::default(),
        lazer_stage: None,
        stable_directories: Some((
            PathBuf::from("/custom-beatmaps"),
            PathBuf::from("/osu/Skins"),
        )),
    };
    let patch: serde_json::Value =
        serde_json::from_str(&runtime_settings_patch(&task).unwrap()).unwrap();
    assert_eq!(patch["General"]["OsuSongsDir"], "/custom-beatmaps");
    assert_eq!(patch["General"]["OsuSkinsDir"], "/osu/Skins");
    assert_eq!(patch["General"]["OsuReplaysDir"], "/downloads");
}

#[test]
fn replay_path_parts_preserve_foreign_separators_and_roots() {
    assert_eq!(
        replay_path_parts("/home/a/回放.osr"),
        ("/home/a", "回放.osr")
    );
    assert_eq!(
        replay_path_parts(r"D:\osu!\Replays\play.osr"),
        (r"D:\osu!\Replays", "play.osr")
    );
    assert_eq!(
        replay_path_parts(r"\\host\share\play.osr"),
        (r"\\host\share", "play.osr")
    );
    assert_eq!(replay_path_parts(r"D:\a.osr"), (r"D:\", "a.osr"));
    assert_eq!(replay_path_parts("/a.osr"), ("/", "a.osr"));
    assert_eq!(safe_stem("/home/user/Replay Files/a:b?.osr"), "a_b");
}
