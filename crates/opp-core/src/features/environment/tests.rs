//! `evaluate` 的四象限（客户端类型 × 能力位）、平台 × 客户端全组合、
//! `reason_code` 契约与 `FeatureId` 线上命名（snake_case）单元测试。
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

// 基准事实下（各能力位为真、进程已停止）按 平台 × 客户端 全组合给出
// 全部功能的期望「状态 + reason_code」，显式覆盖四个组合。

#[test]
fn matrix_windows_stable_covers_all_features() {
    let probe = Facts {
        windows: true,
        ..facts(LocalClient::Stable)
    };
    let rows: [(FeatureId, Availability, Option<&str>); 9] = [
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
    let rows: [(FeatureId, Availability, Option<&str>); 9] = [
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
    let rows: [(FeatureId, Availability, Option<&str>); 9] = [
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
    let rows: [(FeatureId, Availability, Option<&str>); 9] = [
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

// FeatureId 的线上契约：serde 蛇形命名，FromStr 与其同源解码。

#[test]
fn feature_id_wire_names_are_snake_case_and_parseable() {
    let rows: [(FeatureId, &str); 9] = [
        (FeatureId::GameLaunch, "game_launch"),
        (FeatureId::BeatmapImport, "beatmap_import"),
        (FeatureId::LocalRead, "local_read"),
        (FeatureId::CollectionWrite, "collection_write"),
        (FeatureId::LazerDedupe, "lazer_dedupe"),
        (FeatureId::StableVideoFix, "stable_video_fix"),
        (FeatureId::DanserRender, "danser_render"),
        (FeatureId::FileAssociation, "file_association"),
        (FeatureId::DisplayGamma, "display_gamma"),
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
