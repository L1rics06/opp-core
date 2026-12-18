//! `evaluate` 的四象限（客户端类型 × 能力位）、平台 × 客户端全组合、
//! `reason_code` 契约、tosu / OBS 工具域判定与 `FeatureId` 线上命名
//! （snake_case）单元测试。
use super::*;

use crate::features::local_analysis::models::LocalClient;
use crate::infrastructure::platform::ProcessState;

fn facts(client: LocalClient) -> Facts {
    Facts {
        windows: true,
        client,
        launchable: true,
        readable: true,
        writable: true,
        ffmpeg: true,
        danser: true,
        process: ProcessState::Stopped,
    }
}

fn tosu_facts() -> TosuFacts {
    TosuFacts {
        installed: true,
        permission_blocked: false,
        owned_running: false,
        any_running: false,
        state_known: true,
    }
}

fn obs_facts() -> ObsFacts {
    ObsFacts {
        url_valid: true,
        running: true,
        state_known: true,
    }
}

fn status_of(feature: FeatureId, facts: &Facts) -> Availability {
    evaluate(feature, facts).status
}

#[test]
fn stable_import_follows_writable() {
    let mut probe = facts(LocalClient::Stable);
    assert_eq!(
        status_of(FeatureId::BeatmapImport, &probe),
        Availability::Available
    );

    probe.writable = false;
    assert_eq!(
        status_of(FeatureId::BeatmapImport, &probe),
        Availability::MissingConfiguration
    );
}

#[test]
fn lazer_import_follows_launchable() {
    let mut probe = facts(LocalClient::Lazer);
    assert_eq!(
        status_of(FeatureId::BeatmapImport, &probe),
        Availability::Available
    );

    probe.launchable = false;
    assert_eq!(
        status_of(FeatureId::BeatmapImport, &probe),
        Availability::MissingConfiguration
    );
}

#[test]
fn import_quadrants_client_times_capability() {
    // Stable × 不可写 与 Lazer × 不可启动 两个象限都不可用。
    let mut stable_unwritable = facts(LocalClient::Stable);
    stable_unwritable.writable = false;
    assert_ne!(
        status_of(FeatureId::BeatmapImport, &stable_unwritable),
        Availability::Available
    );

    let mut lazer_unlaunchable = facts(LocalClient::Lazer);
    lazer_unlaunchable.launchable = false;
    assert_ne!(
        status_of(FeatureId::BeatmapImport, &lazer_unlaunchable),
        Availability::Available
    );
}

#[test]
fn game_launch_follows_launchable() {
    let mut probe = facts(LocalClient::Stable);
    assert_eq!(
        status_of(FeatureId::GameLaunch, &probe),
        Availability::Available
    );

    probe.launchable = false;
    assert_eq!(
        status_of(FeatureId::GameLaunch, &probe),
        Availability::MissingConfiguration
    );
}

#[test]
fn local_read_follows_readable() {
    let mut probe = facts(LocalClient::Stable);
    assert_eq!(
        status_of(FeatureId::LocalRead, &probe),
        Availability::Available
    );

    probe.readable = false;
    assert_eq!(
        status_of(FeatureId::LocalRead, &probe),
        Availability::MissingConfiguration
    );
}

#[test]
fn collection_write_is_unsupported_until_migrated() {
    for client in [LocalClient::Stable, LocalClient::Lazer] {
        let probe = facts(client);
        assert_eq!(
            status_of(FeatureId::CollectionWrite, &probe),
            Availability::Unsupported
        );
    }
}

#[test]
fn lazer_dedupe_requires_lazer_stopped_writable() {
    let probe = facts(LocalClient::Lazer);
    assert_eq!(
        status_of(FeatureId::LazerDedupe, &probe),
        Availability::Available
    );
}

#[test]
fn lazer_dedupe_rejects_stable_client() {
    let probe = facts(LocalClient::Stable);
    assert_eq!(
        status_of(FeatureId::LazerDedupe, &probe),
        Availability::Unsupported
    );
}

#[test]
fn lazer_dedupe_blocked_while_game_running() {
    let mut probe = facts(LocalClient::Lazer);
    probe.process = ProcessState::Running;
    assert_eq!(
        status_of(FeatureId::LazerDedupe, &probe),
        Availability::TemporarilyBlocked
    );
}

#[test]
fn lazer_dedupe_fails_detection_when_process_unknown() {
    let mut probe = facts(LocalClient::Lazer);
    probe.process = ProcessState::Unknown;
    assert_eq!(
        status_of(FeatureId::LazerDedupe, &probe),
        Availability::DetectionFailed
    );
}

#[test]
fn lazer_dedupe_requires_writable() {
    let mut probe = facts(LocalClient::Lazer);
    probe.writable = false;
    assert_eq!(
        status_of(FeatureId::LazerDedupe, &probe),
        Availability::MissingConfiguration
    );
}

#[test]
fn stable_video_fix_requires_stable_ffmpeg_writable_stopped() {
    let probe = facts(LocalClient::Stable);
    assert_eq!(
        status_of(FeatureId::StableVideoFix, &probe),
        Availability::Available
    );
}

#[test]
fn stable_video_fix_rejects_lazer_client() {
    let probe = facts(LocalClient::Lazer);
    assert_eq!(
        status_of(FeatureId::StableVideoFix, &probe),
        Availability::Unsupported
    );
}

#[test]
fn stable_video_fix_requires_ffmpeg() {
    let mut probe = facts(LocalClient::Stable);
    probe.ffmpeg = false;
    assert_eq!(
        status_of(FeatureId::StableVideoFix, &probe),
        Availability::MissingDependency
    );
}

#[test]
fn stable_video_fix_requires_writable() {
    let mut probe = facts(LocalClient::Stable);
    probe.writable = false;
    assert_eq!(
        status_of(FeatureId::StableVideoFix, &probe),
        Availability::MissingConfiguration
    );
}

#[test]
fn stable_video_fix_blocked_while_game_running() {
    let mut probe = facts(LocalClient::Stable);
    probe.process = ProcessState::Running;
    assert_eq!(
        status_of(FeatureId::StableVideoFix, &probe),
        Availability::TemporarilyBlocked
    );
}

#[test]
fn danser_render_requires_danser() {
    let mut probe = facts(LocalClient::Lazer);
    assert_eq!(
        status_of(FeatureId::DanserRender, &probe),
        Availability::Available
    );

    probe.danser = false;
    assert_eq!(
        status_of(FeatureId::DanserRender, &probe),
        Availability::MissingDependency
    );
}

#[test]
fn danser_render_requires_ffmpeg() {
    let mut probe = facts(LocalClient::Lazer);
    probe.ffmpeg = false;
    assert_eq!(
        status_of(FeatureId::DanserRender, &probe),
        Availability::MissingDependency
    );

    // 两个依赖各自缺失都要被拦下，不能只检查其中之一。
    probe.danser = false;
    probe.ffmpeg = true;
    assert_eq!(
        status_of(FeatureId::DanserRender, &probe),
        Availability::MissingDependency
    );
}

// 基准事实下（各能力位为真、进程已停止）按 平台 × 客户端 全组合给出
// 全部功能的期望「状态 + reason_code」，显式覆盖四个组合。

#[test]
fn matrix_windows_stable_covers_all_features() {
    let probe = Facts {
        windows: true,
        ..facts(LocalClient::Stable)
    };
    let rows: [(FeatureId, Availability, Option<&str>); 12] = [
        (FeatureId::GameLaunch, Availability::Available, None),
        (FeatureId::BeatmapImport, Availability::Available, None),
        (FeatureId::LocalRead, Availability::Available, None),
        (
            FeatureId::CollectionWrite,
            Availability::Unsupported,
            Some("unsupported"),
        ),
        (
            FeatureId::LazerDedupe,
            Availability::Unsupported,
            Some("unsupported"),
        ),
        (FeatureId::StableVideoFix, Availability::Available, None),
        (FeatureId::DanserRender, Availability::Available, None),
        (FeatureId::FileAssociation, Availability::Available, None),
        (FeatureId::DisplayGamma, Availability::Available, None),
        (
            FeatureId::TosuStart,
            Availability::Unsupported,
            Some("unsupported"),
        ),
        (
            FeatureId::TosuStop,
            Availability::Unsupported,
            Some("unsupported"),
        ),
        (
            FeatureId::ObsConnect,
            Availability::Unsupported,
            Some("unsupported"),
        ),
    ];
    for (feature, status, reason) in rows {
        let report = evaluate(feature, &probe);
        assert_eq!(report.feature, feature);
        assert_eq!(
            report.status, status,
            "{feature:?} 状态不符（windows × stable）"
        );
        assert_eq!(
            report.reason_code.as_deref(),
            reason,
            "{feature:?} reason_code 不符（windows × stable）"
        );
    }
}

#[test]
fn matrix_windows_lazer_covers_all_features() {
    let probe = Facts {
        windows: true,
        ..facts(LocalClient::Lazer)
    };
    let rows: [(FeatureId, Availability, Option<&str>); 12] = [
        (FeatureId::GameLaunch, Availability::Available, None),
        (FeatureId::BeatmapImport, Availability::Available, None),
        (FeatureId::LocalRead, Availability::Available, None),
        (
            FeatureId::CollectionWrite,
            Availability::Unsupported,
            Some("unsupported"),
        ),
        (FeatureId::LazerDedupe, Availability::Available, None),
        (
            FeatureId::StableVideoFix,
            Availability::Unsupported,
            Some("unsupported"),
        ),
        (FeatureId::DanserRender, Availability::Available, None),
        (FeatureId::FileAssociation, Availability::Available, None),
        (FeatureId::DisplayGamma, Availability::Available, None),
        (
            FeatureId::TosuStart,
            Availability::Unsupported,
            Some("unsupported"),
        ),
        (
            FeatureId::TosuStop,
            Availability::Unsupported,
            Some("unsupported"),
        ),
        (
            FeatureId::ObsConnect,
            Availability::Unsupported,
            Some("unsupported"),
        ),
    ];
    for (feature, status, reason) in rows {
        let report = evaluate(feature, &probe);
        assert_eq!(report.feature, feature);
        assert_eq!(
            report.status, status,
            "{feature:?} 状态不符（windows × lazer）"
        );
        assert_eq!(
            report.reason_code.as_deref(),
            reason,
            "{feature:?} reason_code 不符（windows × lazer）"
        );
    }
}

#[test]
fn matrix_linux_stable_covers_all_features() {
    let probe = Facts {
        windows: false,
        ..facts(LocalClient::Stable)
    };
    let rows: [(FeatureId, Availability, Option<&str>); 12] = [
        (FeatureId::GameLaunch, Availability::Available, None),
        (FeatureId::BeatmapImport, Availability::Available, None),
        (FeatureId::LocalRead, Availability::Available, None),
        (
            FeatureId::CollectionWrite,
            Availability::Unsupported,
            Some("unsupported"),
        ),
        (
            FeatureId::LazerDedupe,
            Availability::Unsupported,
            Some("unsupported"),
        ),
        (FeatureId::StableVideoFix, Availability::Available, None),
        (FeatureId::DanserRender, Availability::Available, None),
        (
            FeatureId::FileAssociation,
            Availability::Unsupported,
            Some("unsupported"),
        ),
        (
            FeatureId::DisplayGamma,
            Availability::Unsupported,
            Some("unsupported"),
        ),
        (
            FeatureId::TosuStart,
            Availability::Unsupported,
            Some("unsupported"),
        ),
        (
            FeatureId::TosuStop,
            Availability::Unsupported,
            Some("unsupported"),
        ),
        (
            FeatureId::ObsConnect,
            Availability::Unsupported,
            Some("unsupported"),
        ),
    ];
    for (feature, status, reason) in rows {
        let report = evaluate(feature, &probe);
        assert_eq!(report.feature, feature);
        assert_eq!(
            report.status, status,
            "{feature:?} 状态不符（linux × stable）"
        );
        assert_eq!(
            report.reason_code.as_deref(),
            reason,
            "{feature:?} reason_code 不符（linux × stable）"
        );
    }
}

#[test]
fn matrix_linux_lazer_covers_all_features() {
    let probe = Facts {
        windows: false,
        ..facts(LocalClient::Lazer)
    };
    let rows: [(FeatureId, Availability, Option<&str>); 12] = [
        (FeatureId::GameLaunch, Availability::Available, None),
        (FeatureId::BeatmapImport, Availability::Available, None),
        (FeatureId::LocalRead, Availability::Available, None),
        (
            FeatureId::CollectionWrite,
            Availability::Unsupported,
            Some("unsupported"),
        ),
        (FeatureId::LazerDedupe, Availability::Available, None),
        (
            FeatureId::StableVideoFix,
            Availability::Unsupported,
            Some("unsupported"),
        ),
        (FeatureId::DanserRender, Availability::Available, None),
        (
            FeatureId::FileAssociation,
            Availability::Unsupported,
            Some("unsupported"),
        ),
        (
            FeatureId::DisplayGamma,
            Availability::Unsupported,
            Some("unsupported"),
        ),
        (
            FeatureId::TosuStart,
            Availability::Unsupported,
            Some("unsupported"),
        ),
        (
            FeatureId::TosuStop,
            Availability::Unsupported,
            Some("unsupported"),
        ),
        (
            FeatureId::ObsConnect,
            Availability::Unsupported,
            Some("unsupported"),
        ),
    ];
    for (feature, status, reason) in rows {
        let report = evaluate(feature, &probe);
        assert_eq!(report.feature, feature);
        assert_eq!(
            report.status, status,
            "{feature:?} 状态不符（linux × lazer）"
        );
        assert_eq!(
            report.reason_code.as_deref(),
            reason,
            "{feature:?} reason_code 不符（linux × lazer）"
        );
    }
}

// 每个非可用状态都有稳定的 reason_code，供宿主按码分支。

#[test]
fn reason_codes_follow_the_status_contract() {
    let mut probe = facts(LocalClient::Lazer);

    probe.writable = false;
    let report = evaluate(FeatureId::LazerDedupe, &probe);
    assert_eq!(report.status, Availability::MissingConfiguration);
    assert_eq!(report.reason_code.as_deref(), Some("missing_configuration"));
    assert!(report.suggested_action.is_some());

    probe.writable = true;
    probe.danser = false;
    let report = evaluate(FeatureId::DanserRender, &probe);
    assert_eq!(report.status, Availability::MissingDependency);
    assert_eq!(report.reason_code.as_deref(), Some("missing_dependency"));

    probe.danser = true;
    probe.process = ProcessState::Running;
    let report = evaluate(FeatureId::LazerDedupe, &probe);
    assert_eq!(report.status, Availability::TemporarilyBlocked);
    assert_eq!(report.reason_code.as_deref(), Some("game_running"));

    probe.process = ProcessState::Unknown;
    let report = evaluate(FeatureId::LazerDedupe, &probe);
    assert_eq!(report.status, Availability::DetectionFailed);
    assert_eq!(
        report.reason_code.as_deref(),
        Some("process_detection_failed")
    );
}

// tosu / OBS 工具域：按进程归属与设置事实区分未配置、运行中、权限阻止与
// 探测失败；`evaluate` 不承担工具域判定。

#[test]
fn tosu_start_reports_unconfigured_when_not_installed() {
    let mut probe = tosu_facts();
    probe.installed = false;
    let report = evaluate_tosu_start(&probe);
    assert_eq!(report.feature, FeatureId::TosuStart);
    assert_eq!(report.status, Availability::MissingConfiguration);
    assert_eq!(report.reason_code.as_deref(), Some("missing_configuration"));
    assert!(report.suggested_action.is_some());
}

#[test]
fn tosu_start_reports_permission_blocked_when_install_untrusted() {
    let mut probe = tosu_facts();
    probe.installed = false;
    probe.permission_blocked = true;
    let report = evaluate_tosu_start(&probe);
    assert_eq!(report.status, Availability::TemporarilyBlocked);
    assert_eq!(report.reason_code.as_deref(), Some("permission_blocked"));
}

#[test]
fn tosu_start_available_and_distinguishes_running_instance() {
    let report = evaluate_tosu_start(&tosu_facts());
    assert_eq!(report.status, Availability::Available);
    assert_eq!(report.reason_code, None);

    // 已有实例（外部或托管）时 start 会直接连接，仍可用但带 already_running。
    let mut external = tosu_facts();
    external.any_running = true;
    let report = evaluate_tosu_start(&external);
    assert_eq!(report.status, Availability::Available);
    assert_eq!(report.reason_code.as_deref(), Some("already_running"));

    let mut owned = external;
    owned.owned_running = true;
    assert_eq!(
        evaluate_tosu_start(&owned).reason_code.as_deref(),
        Some("already_running")
    );
}

#[test]
fn tosu_start_fails_detection_when_state_unknown() {
    let mut probe = tosu_facts();
    probe.state_known = false;
    let report = evaluate_tosu_start(&probe);
    assert_eq!(report.status, Availability::DetectionFailed);
    assert_eq!(
        report.reason_code.as_deref(),
        Some("process_detection_failed")
    );
}

#[test]
fn tosu_stop_available_only_for_owned_instance() {
    let mut probe = tosu_facts();
    probe.owned_running = true;
    let report = evaluate_tosu_stop(&probe);
    assert_eq!(report.feature, FeatureId::TosuStop);
    assert_eq!(report.status, Availability::Available);
    assert_eq!(report.reason_code, None);
}

#[test]
fn tosu_stop_never_assumes_stopping_external_instance() {
    let mut probe = tosu_facts();
    probe.any_running = true;
    let report = evaluate_tosu_stop(&probe);
    assert_eq!(report.status, Availability::TemporarilyBlocked);
    assert_eq!(report.reason_code.as_deref(), Some("external_instance"));
}

#[test]
fn tosu_stop_requires_a_managed_instance() {
    let report = evaluate_tosu_stop(&tosu_facts());
    assert_eq!(report.status, Availability::MissingConfiguration);
    assert_eq!(report.reason_code.as_deref(), Some("no_managed_instance"));
}

#[test]
fn tosu_stop_fails_detection_when_state_unknown() {
    let mut probe = tosu_facts();
    probe.state_known = false;
    probe.owned_running = true;
    assert_eq!(
        evaluate_tosu_stop(&probe).status,
        Availability::DetectionFailed
    );
}

#[test]
fn obs_connect_requires_configured_url() {
    let mut probe = obs_facts();
    probe.url_valid = false;
    let report = evaluate_obs_connect(&probe);
    assert_eq!(report.feature, FeatureId::ObsConnect);
    assert_eq!(report.status, Availability::MissingConfiguration);
    assert_eq!(report.reason_code.as_deref(), Some("missing_configuration"));
}

#[test]
fn obs_connect_blocked_while_obs_stopped() {
    let mut probe = obs_facts();
    probe.running = false;
    let report = evaluate_obs_connect(&probe);
    assert_eq!(report.status, Availability::TemporarilyBlocked);
    assert_eq!(report.reason_code.as_deref(), Some("obs_not_running"));
}

#[test]
fn obs_connect_available_when_url_valid_and_running() {
    let report = evaluate_obs_connect(&obs_facts());
    assert_eq!(report.status, Availability::Available);
    assert_eq!(report.reason_code, None);
}

#[test]
fn obs_connect_fails_detection_when_state_unknown() {
    let mut probe = obs_facts();
    probe.state_known = false;
    assert_eq!(
        evaluate_obs_connect(&probe).status,
        Availability::DetectionFailed
    );
}

#[test]
fn evaluate_reports_tool_features_as_unsupported() {
    let probe = facts(LocalClient::Stable);
    for feature in [
        FeatureId::TosuStart,
        FeatureId::TosuStop,
        FeatureId::ObsConnect,
    ] {
        let report = evaluate(feature, &probe);
        assert_eq!(report.status, Availability::Unsupported);
        assert_eq!(report.reason_code.as_deref(), Some("unsupported"));
        assert_eq!(
            report.message.as_deref(),
            Some("该功能属于外部工具域，请使用对应的专用能力判定。")
        );
    }
}

// FeatureId 的线上契约：serde 蛇形命名，FromStr 与其同源解码。

#[test]
fn feature_id_wire_names_are_snake_case_and_parseable() {
    let rows: [(FeatureId, &str); 12] = [
        (FeatureId::GameLaunch, "game_launch"),
        (FeatureId::BeatmapImport, "beatmap_import"),
        (FeatureId::LocalRead, "local_read"),
        (FeatureId::CollectionWrite, "collection_write"),
        (FeatureId::LazerDedupe, "lazer_dedupe"),
        (FeatureId::StableVideoFix, "stable_video_fix"),
        (FeatureId::DanserRender, "danser_render"),
        (FeatureId::FileAssociation, "file_association"),
        (FeatureId::DisplayGamma, "display_gamma"),
        (FeatureId::TosuStart, "tosu_start"),
        (FeatureId::TosuStop, "tosu_stop"),
        (FeatureId::ObsConnect, "obs_connect"),
    ];
    for (feature, name) in rows {
        assert_eq!(
            serde_json::to_value(feature).unwrap(),
            serde_json::json!(name)
        );
        assert_eq!(
            serde_json::from_value::<FeatureId>(serde_json::json!(name)).unwrap(),
            feature
        );
        assert_eq!(name.parse::<FeatureId>().unwrap(), feature);
    }
}

#[test]
fn feature_id_parse_rejects_unknown_names_as_invalid_args() {
    let error = "stable_video".parse::<FeatureId>().unwrap_err();
    assert_eq!(error.code, "INVALID_ARGS");
    // 契约区分大小写，不接受 PascalCase 命名。
    assert!("GameLaunch".parse::<FeatureId>().is_err());
}
