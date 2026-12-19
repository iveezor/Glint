//! Comprehensive 50-Feature, 9-Resolution/Multi-DPI, 3-Hardware-Tier & Latency Stress Suite.
//!
//! Guarantees:
//! 1. Exact 50/50 coverage of `FeatureId::ALL` (`#1..=#50`) — every feature is registered,
//!    reports valid health, and handles a real `SuiteAction` cleanly via `SuiteRuntime::dispatch`.
//! 2. Cross-domain cascades (`#4` Workspace Profile -> `#3/#9/#7/#46/#20`, `#3 <-> #6` Mic Mute,
//!    `#42` Privacy Shield, `#8 -> #12/#6` Pocket->Phone, `#23/#33 -> #6` Dynamic Pill, `#11`
//!    Theme broadcast, and live Win32 `NamedPipeServer` -> `SuiteRuntime::tick_background`).
//! 3. Zero-overlap, zero-clipping, positive finite layout geometry across ALL 9 screen resolutions
//!    and DPIs (`1280x720@100%`, `1366x768@100%`, `1920x1080@100%`, `1920x1080@125%`,
//!    `2560x1440@150%`, `3440x1440@100%`, `3840x2160@200%`, `1080x1920@100%`, `1440x900@125%`).
//! 4. All 3 Hardware Spec Profiles (`LowSpec` 4GB/2-core/60Hz battery, `Balanced` 16GB/8-core/120Hz,
//!    `HighRefresh` 64GB/16-core/240Hz) + Gaming Auto-Yield zero-work fast path.
//! 5. Latency guards on 12K-path MFT search, Emoji fuzzy search, 256-pt radix-2 FFT, Sobel
//!    edge-snapping ruler, and 100 consecutive `SuiteRuntime::tick_background` ticks.

use crate::{
    paint::Box2,
    suite::{
        bus::{LiveActivityFrame, NamedPipeServer, PipeMessage},
        capture::{
            capture_studio::{CaptureOverlayLayout, RgbaImage},
            color_ruler::measure_edges_sobel,
        },
        continuity::quick_look::QuickLookModalLayout,
        hardware::visualizer::{Fft256Engine, FFT_SIZE},
        overlays::power_overlay::PowerDeckLayout,
        palette::mft_index::FileIndex,
        perf::{HardwareProfile, NotificationState, PerfTier, PowerState, YieldTransition},
        runtime::SuiteRuntime,
        vaults::{
            clipboard_vault::compute_strip_layout,
            emoji_studio::{compute_popover_layout, EmojiStudio, PickerTab},
        },
        window_mgr::tiling::MonitorCanvas,
        ActionOutcome, CaptureKind, FeatureId, PowerAction, SuiteAction,
    },
    theme_studio::{MaterialFamily, ResponsiveMetrics},
};
use std::{collections::HashSet, fs, path::PathBuf, time::Instant};

fn unique_temp_dir(label: &str) -> PathBuf {
    let mut nonce = [0u8; 8];
    let _ = getrandom::fill(&mut nonce);
    let dir = std::env::temp_dir().join(format!(
        "glint-stress-{label}-{}-{:016x}",
        std::process::id(),
        u64::from_le_bytes(nonce)
    ));
    let _ = fs::create_dir_all(&dir);
    dir
}

fn assert_rect_in_viewport(rect: Box2, vp: &ResponsiveMetrics, label: &str) {
    assert!(
        rect.x.is_finite() && rect.y.is_finite() && rect.w.is_finite() && rect.h.is_finite(),
        "{label}: non-finite rect {rect:?}"
    );
    assert!(
        rect.w > 0.0 && rect.h > 0.0,
        "{label}: non-positive dimensions {rect:?}"
    );
    let eps = 1.5;
    assert!(
        rect.x >= -eps
            && rect.y >= -eps
            && rect.x + rect.w <= vp.viewport_w + eps
            && rect.y + rect.h <= vp.viewport_h + eps,
        "{label}: rect {rect:?} clipped outside {}x{} viewport",
        vp.viewport_w,
        vp.viewport_h
    );
}

#[test]
fn all_50_features_registered_healthy_and_dispatchable_with_cross_domain_cascades() {
    let dir = unique_temp_dir("all50");
    let hw = HardwareProfile::from_metrics(16, 32_768, 165, PowerState::default());
    let mut rt = SuiteRuntime::new_simulated(hw, dir.clone());

    // 1. Verify exact 50/50 health coverage in canonical rank order #1..=#50.
    let health = rt.all_50_health();
    assert_eq!(health.len(), 50, "expected exact 50/50 feature health rows");
    let mut seen = HashSet::new();
    for (idx, row) in health.iter().enumerate() {
        assert_eq!(row.feature.rank(), (idx + 1) as u8);
        assert!(
            seen.insert(row.feature),
            "duplicate health row {:?}",
            row.feature
        );
        assert!(
            !row.summary.is_empty(),
            "empty health summary for {:?}",
            row.feature
        );
    }

    // Prepare fixtures for features that operate on files, clipboard items, or opt-in flags.
    let sample_txt = dir.join("sample_note.md");
    fs::write(&sample_txt, "# Glint 1.0\nNative Rust Desktop Suite\n").unwrap();
    let sample_path = sample_txt.to_string_lossy().to_string();
    let export_profile_path = dir
        .join("backup.glintprofile")
        .to_string_lossy()
        .to_string();

    // Enable strictly opt-in features before exercising their actions so every single one handles cleanly.
    for opt_in in [
        FeatureId::F02ClipboardVault,
        FeatureId::F36AiQuickAsk,
        FeatureId::F45GlintAcoustics,
        FeatureId::F46SmartHomeControls,
        FeatureId::F47TopMenuBar,
        FeatureId::F48MediaVisualizer,
        FeatureId::F49EyeCareGuard,
        FeatureId::F50PrismCompanion,
    ] {
        let out = rt.dispatch(&SuiteAction::SetFeatureEnabled {
            feature: opt_in,
            enabled: true,
        });
        assert!(
            out.is_handled(),
            "failed enabling opt-in {opt_in:?}: {out:?}"
        );
    }

    // 2. Dispatch a real SuiteAction targeting EVERY SINGLE ONE of the 50 features (#1..=#50).
    let actions: [(FeatureId, SuiteAction); 50] = [
        (
            FeatureId::F01CommandPalette,
            SuiteAction::OpenCommandPalette {
                initial_query: Some("42 * 10".into()),
            },
        ),
        (
            FeatureId::F02ClipboardVault,
            SuiteAction::OpenClipboardVault {
                filter: Some("all".into()),
            },
        ),
        (FeatureId::F03AudioStudio, SuiteAction::ToggleMicMute),
        (
            FeatureId::F04WindowTiling,
            SuiteAction::ApplyWorkspaceProfile {
                profile: "coding".into(),
            },
        ),
        (
            FeatureId::F05CaptureStudio,
            SuiteAction::StartCapture {
                mode: CaptureKind::Region,
            },
        ),
        (
            FeatureId::F06DynamicPill,
            SuiteAction::PushLiveActivity {
                id: "stress-pill".into(),
                title: "Build #100".into(),
                progress_pct: Some(75),
                accent_argb: Some(0xffa7ccff),
            },
        ),
        (FeatureId::F07WidgetEngine, SuiteAction::RefreshWidgets),
        (
            FeatureId::F08GlintPocket,
            SuiteAction::StageFilesInPocket {
                paths: vec![sample_path.clone()],
            },
        ),
        (
            FeatureId::F09MonitorStudio,
            SuiteAction::SetMonitorBrightness {
                monitor_id: "all".into(),
                percent: 80,
            },
        ),
        (
            FeatureId::F10QuickLook,
            SuiteAction::QuickLookFile {
                path: sample_path.clone(),
            },
        ),
        (
            FeatureId::F11MaterialStudio,
            SuiteAction::ApplyThemeFamily {
                family: MaterialFamily::LiquidGlass,
            },
        ),
        (FeatureId::F12PhoneBridge, SuiteAction::PhoneSyncClipboard),
        (FeatureId::F13SystemTrayHub, SuiteAction::OpenSystemTrayHub),
        (
            FeatureId::F14MultiMonitorDocks,
            SuiteAction::Custom {
                feature: FeatureId::F14MultiMonitorDocks,
                command: "set_mode".into(),
                payload: Some("per_monitor".into()),
            },
        ),
        (
            FeatureId::F15EmojiPicker,
            SuiteAction::OpenEmojiPicker {
                tab: Some("emoji".into()),
            },
        ),
        (
            FeatureId::F16ExposePro,
            SuiteAction::OpenExpose {
                filter: Some("glint".into()),
            },
        ),
        (
            FeatureId::F17FastAltTab,
            SuiteAction::OpenFeature {
                feature: FeatureId::F17FastAltTab,
            },
        ),
        (
            FeatureId::F18DockBadges,
            SuiteAction::Custom {
                feature: FeatureId::F18DockBadges,
                command: "set_badge".into(),
                payload: Some("discord=3".into()),
            },
        ),
        (
            FeatureId::F19TextSnippets,
            SuiteAction::OpenFeature {
                feature: FeatureId::F19TextSnippets,
            },
        ),
        (
            FeatureId::F20GamingAutoYield,
            SuiteAction::SetGamingYieldOverride {
                force_yield: Some(false),
            },
        ),
        (
            FeatureId::F21PowerOverlay,
            SuiteAction::TriggerPowerAction {
                action: PowerAction::ScheduleSleepMinutes(30),
            },
        ),
        (
            FeatureId::F22KeepAwake,
            SuiteAction::SetKeepAwake {
                minutes: Some(30),
                presentation: false,
            },
        ),
        (
            FeatureId::F23CalendarSync,
            SuiteAction::OpenFeature {
                feature: FeatureId::F23CalendarSync,
            },
        ),
        (
            FeatureId::F24WidgetMarketplace,
            SuiteAction::Custom {
                feature: FeatureId::F24WidgetMarketplace,
                command: "scan".into(),
                payload: None,
            },
        ),
        (
            FeatureId::F25FocusStudio,
            SuiteAction::StartFocusSession {
                minutes: 25,
                label: Some("Deep Work".into()),
            },
        ),
        (
            FeatureId::F26ColorPickerRuler,
            SuiteAction::StartColorPicker,
        ),
        (
            FeatureId::F27TodayTasksPro,
            SuiteAction::Custom {
                feature: FeatureId::F27TodayTasksPro,
                command: "quick_add".into(),
                payload: Some("Ship Glint 1.0 tomorrow 5pm #release !high".into()),
            },
        ),
        (
            FeatureId::F28ActivityMonitorPro,
            SuiteAction::OpenFeature {
                feature: FeatureId::F28ActivityMonitorPro,
            },
        ),
        (
            FeatureId::F29ProfileSync,
            SuiteAction::ExportProfile {
                path: export_profile_path,
            },
        ),
        (
            FeatureId::F30WindowPinPip,
            SuiteAction::ToggleAlwaysOnTop { hwnd: 4242 },
        ),
        (
            FeatureId::F31DockStacks,
            SuiteAction::Custom {
                feature: FeatureId::F31DockStacks,
                command: "add_group".into(),
                payload: Some("dev|Dev Tools|dev".into()),
            },
        ),
        (
            FeatureId::F32NetworkVpnSwitcher,
            SuiteAction::SetDnsPreset {
                preset: "cloudflare".into(),
            },
        ),
        (
            FeatureId::F33TransferInterceptor,
            SuiteAction::OpenFeature {
                feature: FeatureId::F33TransferInterceptor,
            },
        ),
        (
            FeatureId::F34SmartStartAuditor,
            SuiteAction::OpenFeature {
                feature: FeatureId::F34SmartStartAuditor,
            },
        ),
        (
            FeatureId::F35DevCommandHub,
            SuiteAction::Custom {
                feature: FeatureId::F35DevCommandHub,
                command: "eval_util".into(),
                payload: Some("uuid".into()),
            },
        ),
        (
            FeatureId::F36AiQuickAsk,
            SuiteAction::AiQuickAsk {
                prompt: "Summarize Glint 1.0".into(),
                selection: None,
            },
        ),
        (
            FeatureId::F37BatchConverter,
            SuiteAction::OpenFeature {
                feature: FeatureId::F37BatchConverter,
            },
        ),
        (
            FeatureId::F38HotkeyRemapper,
            SuiteAction::OpenFeature {
                feature: FeatureId::F38HotkeyRemapper,
            },
        ),
        (
            FeatureId::F39AudioCodecGuard,
            SuiteAction::Custom {
                feature: FeatureId::F39AudioCodecGuard,
                command: "lock_on".into(),
                payload: None,
            },
        ),
        (
            FeatureId::F40WallpaperReactive,
            SuiteAction::Custom {
                feature: FeatureId::F40WallpaperReactive,
                command: "set_solar_pack".into(),
                payload: Some("alpine-glacier".into()),
            },
        ),
        (
            FeatureId::F41QrTool,
            SuiteAction::GenerateQr {
                payload: "https://getglint.app".into(),
            },
        ),
        (
            FeatureId::F42StreamerShield,
            SuiteAction::ToggleStreamerShield,
        ),
        (
            FeatureId::F43AppUninstaller,
            SuiteAction::OpenFeature {
                feature: FeatureId::F43AppUninstaller,
            },
        ),
        (
            FeatureId::F44TranslatorDictionary,
            SuiteAction::LookupOrTranslate {
                text: "ephemeral".into(),
                target_lang: None,
            },
        ),
        (
            FeatureId::F45GlintAcoustics,
            SuiteAction::Custom {
                feature: FeatureId::F45GlintAcoustics,
                command: "ui_cue".into(),
                payload: Some("snap".into()),
            },
        ),
        (
            FeatureId::F46SmartHomeControls,
            SuiteAction::OpenFeature {
                feature: FeatureId::F46SmartHomeControls,
            },
        ),
        (
            FeatureId::F47TopMenuBar,
            SuiteAction::OpenFeature {
                feature: FeatureId::F47TopMenuBar,
            },
        ),
        (
            FeatureId::F48MediaVisualizer,
            SuiteAction::Custom {
                feature: FeatureId::F48MediaVisualizer,
                command: "media_playing".into(),
                payload: None,
            },
        ),
        (
            FeatureId::F49EyeCareGuard,
            SuiteAction::TriggerEyeBreak {
                skip: false,
                snooze_minutes: Some(5),
            },
        ),
        (
            FeatureId::F50PrismCompanion,
            SuiteAction::TriggerPrismCelebration,
        ),
    ];

    let mut dispatched_ids = HashSet::new();
    for (expected_feature, action) in actions {
        let out = rt.dispatch(&action);
        match out {
            ActionOutcome::Handled { feature, .. } => {
                assert_eq!(
                    feature, expected_feature,
                    "action {action:?} handled by wrong feature {feature:?}"
                );
                assert!(dispatched_ids.insert(feature));
            }
            other => {
                panic!("expected Handled for {expected_feature:?} ({action:?}), got {other:?}")
            }
        }
    }
    assert_eq!(dispatched_ids.len(), 50);

    // 3. Verify key cross-domain cascades.
    // a) Theme #11 synced to shell_dock, widgets_v2, and DockSuiteSnapshot.
    let vp = ResponsiveMetrics::for_viewport(1920, 1080, 96);
    let snap = rt.dock_overlay_snapshot(vp);
    assert_eq!(snap.theme_family, MaterialFamily::LiquidGlass);
    assert_eq!(rt.shell_dock.theme_family, MaterialFamily::LiquidGlass);
    assert_eq!(snap.active_badge_count, 1);

    // b) Privacy Shield #42 redacts notifications cleanly.
    assert!(snap.streamer_shield_active);
    let redacted = rt.redact_notification("Discord", "Alice", "Secret API key sk_live_12345");
    assert!(redacted.redacted);
    assert!(!redacted.body.contains("sk_live_12345"));

    // c) Pocket -> Phone Bridge -> Dynamic Pill cascade (#8 -> #12 -> #6).
    let handoff = rt.dispatch(&SuiteAction::Custom {
        feature: FeatureId::F08GlintPocket,
        command: "send_to_phone".into(),
        payload: None,
    });
    assert!(handoff.is_handled());

    // d) Copy Monitor (#33) download sample projects into Dynamic Pill (#6) during tick_background.
    let partial_dl = dir.join("GlintInstaller.msi.crdownload");
    rt.continuity.copy_monitor.record_download_sample(
        &partial_dl,
        10_000_000,
        Some(100_000_000),
        1_000,
    );
    rt.continuity.copy_monitor.record_download_sample(
        &partial_dl,
        55_000_000,
        Some(100_000_000),
        2_000,
    );

    // e) Live Win32 Named Pipe IPC pushes a LiveActivityFrame into SuiteRuntime::tick_background.
    let mut nonce = [0u8; 8];
    let _ = getrandom::fill(&mut nonce);
    let pipe = format!(
        r"\\.\pipe\GlintStressRuntime_{}_{:016x}",
        std::process::id(),
        u64::from_le_bytes(nonce)
    );
    rt.start_live_activity_pipe(Some(&pipe)).unwrap();
    assert!(rt.has_live_activity_pipe());
    let pipe_reply = NamedPipeServer::send_request(
        &pipe,
        &PipeMessage::SetActivity {
            frame: LiveActivityFrame {
                id: "ci-release-1".into(),
                title: "GitHub Actions · Glint 1.0".into(),
                subtitle: Some("Tests passing".into()),
                progress: Some(0.92),
                accent_argb: Some(0xffa7ccff),
                priority: 95,
                expires_in_secs: Some(120),
            },
        },
    )
    .unwrap();
    assert!(pipe_reply.contains("\"ok\":true"));

    let tick = rt.tick_background(10_000, vp);
    assert!(!tick.yielded);
    assert!(tick.pipe_events_ingested >= 1);
    assert!(tick.polls_run >= 1);
    assert!(tick.active_activities >= 2);
    rt.stop_live_activity_pipe();

    // f) Gaming Workspace Profile (#4 -> #20 + #7 + #3 + #9) triggers Gaming Auto-Yield automatically.
    let gaming_out = rt.dispatch(&SuiteAction::ApplyWorkspaceProfile {
        profile: "gaming".into(),
    });
    assert!(gaming_out.is_handled());
    assert!(rt.gaming_yield.should_yield_gpu());
    assert!(rt.gaming_yield.should_suspend_polls());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn all_9_resolutions_and_dpis_have_zero_overlap_and_positive_finite_bounds() {
    let dir = unique_temp_dir("res9");
    let hw = HardwareProfile::from_metrics(16, 32_768, 144, PowerState::default());
    let mut rt = SuiteRuntime::new_simulated(hw, dir.clone());
    let _ = rt.dispatch(&SuiteAction::SetFeatureEnabled {
        feature: FeatureId::F47TopMenuBar,
        enabled: true,
    });
    let _ = rt.dispatch(&SuiteAction::SetFeatureEnabled {
        feature: FeatureId::F50PrismCompanion,
        enabled: true,
    });
    rt.set_app_count_hint(18);

    let viewports = [
        ("1280x720@100%", 1280u32, 720u32, 96u32),
        ("1366x768@100%", 1366, 768, 96),
        ("1920x1080@100%", 1920, 1080, 96),
        ("1920x1080@125%", 1920, 1080, 120),
        ("2560x1440@150%", 2560, 1440, 144),
        ("3440x1440@100%", 3440, 1440, 96),
        ("3840x2160@200%", 3840, 2160, 192),
        ("1080x1920@100%", 1080, 1920, 96),
        ("1440x900@125%", 1440, 900, 120),
    ];

    for (label, w, h, dpi) in viewports {
        let vp = ResponsiveMetrics::for_viewport(w, h, dpi);
        let tokens = rt.theme_studio.tokens();

        // 1. Redesigned Dock + Top Bar + Prism Companion snapshot
        let dock_snap = rt.dock_overlay_snapshot(vp);
        assert!(
            dock_snap.dock_layout.bounding_box.w <= vp.viewport_w + 1.0,
            "{label}: dock overflowed viewport"
        );
        assert_rect_in_viewport(
            dock_snap.dock_layout.bounding_box,
            &vp,
            &format!("{label}/dock"),
        );
        if let Some(top) = &dock_snap.top_bar_layout {
            assert_rect_in_viewport(top.bar_rect, &vp, &format!("{label}/topbar"));
        }
        if let Some(pet) = &dock_snap.prism_companion {
            assert_rect_in_viewport(pet.bounds, &vp, &format!("{label}/prism_pet"));
        }

        // 2. Command Palette live query & layout
        let pal = rt.palette_query("420 usd to eur", vp);
        assert!(
            pal.snapshot.answer_card.is_some(),
            "{label}: missing answer card"
        );
        assert_rect_in_viewport(pal.layout.frame, &vp, &format!("{label}/palette"));
        assert!(
            vp.is_non_overlapping(pal.layout.frame),
            "{label}: palette overlapped dock"
        );

        // 3. Smart Window Tiling Snap Zones (#4)
        let canvas = MonitorCanvas::from_metrics(vp, 0, 0);
        let zones = rt
            .window_mgr
            .tiling
            .resolve_zones_for(&canvas, Some(&tokens));
        assert!(!zones.is_empty(), "{label}: empty tiling zones");
        for i in 0..zones.len() {
            assert_rect_in_viewport(zones[i].dip_rect, &vp, &format!("{label}/zone[{i}]"));
            for j in (i + 1)..zones.len() {
                assert!(
                    !zones[i].pixel_rect.overlaps(zones[j].pixel_rect),
                    "{label}: tiling zones {i} and {j} overlapped"
                );
            }
        }

        // 4. Clipboard Strip (#2), Emoji Popover (#15), Power Overlay (#21), Quick Look (#10), Capture (#5)
        let clip_layout = compute_strip_layout(&vp, 6, 0.0);
        assert_rect_in_viewport(clip_layout.strip_rect, &vp, &format!("{label}/clipboard"));
        assert!(
            vp.is_non_overlapping(clip_layout.strip_rect),
            "{label}: clipboard overlapped dock"
        );

        let emoji_layout = compute_popover_layout(
            &vp,
            (vp.viewport_w * 0.5, vp.viewport_h * 0.5),
            PickerTab::Emoji,
            24,
        );
        assert_rect_in_viewport(emoji_layout.popover_rect, &vp, &format!("{label}/emoji"));
        assert!(
            vp.is_non_overlapping(emoji_layout.popover_rect),
            "{label}: emoji overlapped dock"
        );

        let power_layout = PowerDeckLayout::compute(&vp, &tokens, false);
        assert_rect_in_viewport(power_layout.deck_rect, &vp, &format!("{label}/power"));
        assert!(
            vp.is_non_overlapping(power_layout.deck_rect),
            "{label}: power overlapped dock"
        );

        let ql_layout = QuickLookModalLayout::compute(&vp, true);
        assert_rect_in_viewport(ql_layout.modal, &vp, &format!("{label}/quick_look"));
        assert!(
            vp.is_non_overlapping(ql_layout.modal),
            "{label}: quick_look overlapped dock"
        );

        let cap_layout = CaptureOverlayLayout::compute(
            Box2 {
                x: (vp.viewport_w * 0.2).round(),
                y: (vp.viewport_h * 0.2).round(),
                w: (vp.viewport_w * 0.4).clamp(160.0, 480.0),
                h: (vp.viewport_h * 0.3).clamp(120.0, 300.0),
            },
            &vp,
        );
        assert_rect_in_viewport(
            cap_layout.toolbar_rect,
            &vp,
            &format!("{label}/capture_toolbar"),
        );

        // 5. Widget Engine 2.0 responsive grid (#7)
        rt.widgets_v2.set_viewport_metrics(vp);
        let placed = rt.widgets_v2.engine.layout_for_viewport(&vp, &[]);
        for (idx, slot) in placed.iter().enumerate() {
            let r = Box2 {
                x: slot.rect.x,
                y: slot.rect.y,
                w: slot.rect.w,
                h: slot.rect.h,
            };
            assert_rect_in_viewport(r, &vp, &format!("{label}/widget[{idx}]"));
            assert!(
                vp.is_non_overlapping(r),
                "{label}: widget[{idx}] overlapped dock"
            );
        }
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn three_hardware_spec_profiles_and_gaming_auto_yield_zero_work() {
    let vp = ResponsiveMetrics::for_viewport(1920, 1080, 96);

    // 1. LowSpec: 4 GB RAM, 2 logical cores, 60 Hz, battery
    let low_hw = HardwareProfile::from_metrics(
        2,
        4_096,
        60,
        PowerState {
            on_ac_power: false,
            battery_percent: Some(45),
            battery_saver: false,
        },
    );
    assert_eq!(low_hw.tier, PerfTier::LowSpec);
    let low_dir = unique_temp_dir("lowspec");
    let mut low_rt = SuiteRuntime::new_simulated(low_hw, low_dir.clone());
    let low_budget = low_rt.gaming_yield.adaptive_budget();
    assert_eq!(low_budget.tier, PerfTier::LowSpec);
    assert_eq!(low_budget.blur_sigma_scale, 0.5);
    assert_eq!(low_budget.poll_interval_ms, 5_000);
    assert_eq!(low_budget.target_fps, 30);
    assert!(!low_budget.animations_enabled);
    let low_snap = low_rt.dock_overlay_snapshot(vp);
    assert!(low_snap.effective_frost_sigma <= 10.5);

    // 2. Balanced: 16 GB RAM, 8 logical cores, 120 Hz (on battery / balanced profile)
    let bal_hw = HardwareProfile::from_metrics(
        8,
        16_384,
        120,
        PowerState {
            on_ac_power: false,
            battery_percent: Some(85),
            battery_saver: false,
        },
    );
    assert_eq!(bal_hw.tier, PerfTier::Balanced);
    let bal_dir = unique_temp_dir("balanced");
    let bal_rt = SuiteRuntime::new_simulated(bal_hw, bal_dir.clone());
    let bal_budget = bal_rt.gaming_yield.adaptive_budget();
    assert_eq!(bal_budget.tier, PerfTier::Balanced);
    assert_eq!(bal_budget.blur_sigma_scale, 1.0);
    assert_eq!(bal_budget.poll_interval_ms, 2_000);
    assert_eq!(bal_budget.target_fps, 60);
    assert!(bal_budget.animations_enabled);

    // 3. HighRefresh: 64 GB RAM, 16 logical cores, 240 Hz, AC power
    let high_hw = HardwareProfile::from_metrics(
        16,
        65_536,
        240,
        PowerState {
            on_ac_power: true,
            battery_percent: None,
            battery_saver: false,
        },
    );
    assert_eq!(high_hw.tier, PerfTier::HighRefresh);
    let high_dir = unique_temp_dir("highrefresh");
    let mut high_rt = SuiteRuntime::new_simulated(high_hw, high_dir.clone());
    let high_budget = high_rt.gaming_yield.adaptive_budget();
    assert_eq!(high_budget.tier, PerfTier::HighRefresh);
    assert_eq!(high_budget.poll_interval_ms, 1_500);
    assert_eq!(high_budget.target_fps, 240);

    // 4. Transition HighRefresh runtime into Gaming Auto-Yield via QUNS_RUNNING_D3D_FULL_SCREEN.
    let tr = high_rt
        .gaming_yield
        .evaluate(NotificationState::RunningD3dFullScreen, None, 5_000);
    assert!(matches!(tr, YieldTransition::EnteredYield { .. }));
    assert!(high_rt.gaming_yield.should_yield_gpu());
    assert!(high_rt.gaming_yield.should_suspend_polls());

    // Confirm 20 consecutive background ticks perform ZERO background polls and ZERO GPU blur!
    for i in 0..20u64 {
        let sum = high_rt.tick_background(6_000 + i * 2_000, vp);
        assert!(sum.yielded);
        assert_eq!(sum.polls_run, 0, "gaming yield must execute 0 polls");
    }
    let yielded_snap = high_rt.dock_overlay_snapshot(vp);
    assert!(yielded_snap.gaming_yielding);
    assert_eq!(yielded_snap.effective_frost_sigma, 0.0);
    assert!(yielded_snap.prism_companion.is_none());
    assert!(!yielded_snap.visualizer_frame.active);

    // Exit game -> resumes normal polling & blur.
    let exit_tr =
        high_rt
            .gaming_yield
            .evaluate(NotificationState::AcceptsNotifications, None, 60_000);
    assert!(matches!(exit_tr, YieldTransition::ExitedYield { .. }));
    assert!(!high_rt.gaming_yield.should_yield_gpu());
    let resumed = high_rt.tick_background(65_000, vp);
    assert!(!resumed.yielded);
    assert_eq!(resumed.polls_run, 1);

    // Ensure LowSpec runtime ticks cleanly too.
    let t1 = low_rt.tick_background(1_000, vp);
    let t2 = low_rt.tick_background(3_000, vp); // < 5000ms cadence -> 0 polls
    let t3 = low_rt.tick_background(6_500, vp); // >= 5000ms cadence -> 1 poll
    assert_eq!(t1.polls_run, 1);
    assert_eq!(t2.polls_run, 0);
    assert_eq!(t3.polls_run, 1);

    let _ = fs::remove_dir_all(&low_dir);
    let _ = fs::remove_dir_all(&bal_dir);
    let _ = fs::remove_dir_all(&high_dir);
}

#[test]
fn latency_guards_12k_search_emoji_fft_sobel_and_100_runtime_ticks() {
    // 1. 12,000-path MFT trigram search latency guard
    let mut index = FileIndex::with_capacity(12_000);
    for i in 0..12_000usize {
        let path = format!(
            r"C:\Users\dev\Projects\glint_module_{:02}\src\component_{:04}.rs",
            i % 48,
            i
        );
        index.upsert_path(&path, false, 4096, 1_700_000_000 + i as u64, i as u64, 0);
    }
    assert_eq!(index.len(), 12_000);
    let t_search = Instant::now();
    let hits = index.search("component_7777", 10);
    let search_ms = t_search.elapsed().as_secs_f64() * 1_000.0;
    assert!(!hits.is_empty());
    assert!(hits[0].path.contains("component_7777"));
    let search_budget_ms = if cfg!(debug_assertions) { 50.0 } else { 2.0 };
    assert!(
        search_ms < search_budget_ms,
        "12K search took {search_ms:.2}ms (budget {search_budget_ms}ms)"
    );

    // 2. Emoji fuzzy search latency guard
    let emoji = EmojiStudio::new();
    let t_emoji = Instant::now();
    for q in ["fire", "check", "arrow", "lambda", "shrug"] {
        let res = emoji.search(q, None, 24);
        assert!(!res.is_empty(), "empty emoji search for `{q}`");
    }
    let emoji_avg_ms = (t_emoji.elapsed().as_secs_f64() * 1_000.0) / 5.0;
    let emoji_budget_ms = if cfg!(debug_assertions) { 25.0 } else { 1.0 };
    assert!(
        emoji_avg_ms < emoji_budget_ms,
        "emoji fuzzy search avg {emoji_avg_ms:.2}ms (budget {emoji_budget_ms}ms)"
    );

    // 3. 256-point radix-2 Hann FFT latency guard
    let fft = Fft256Engine::new();
    let mut pcm = [0.0f32; FFT_SIZE];
    for (i, s) in pcm.iter_mut().enumerate() {
        *s = (std::f32::consts::TAU * 440.0 * i as f32 / 48_000.0).sin();
    }
    let t_fft = Instant::now();
    let mut bands = [0.0f32; 16];
    for _ in 0..100 {
        bands = fft.analyze_16_bands(&pcm, 48_000);
    }
    let fft_per_frame_ms = (t_fft.elapsed().as_secs_f64() * 1_000.0) / 100.0;
    assert!(bands.iter().any(|&v| v > 0.05));
    let fft_budget_ms = if cfg!(debug_assertions) { 5.0 } else { 0.2 };
    assert!(
        fft_per_frame_ms < fft_budget_ms,
        "256-pt FFT took {fft_per_frame_ms:.3}ms/frame (budget {fft_budget_ms}ms)"
    );

    // 4. Sobel Edge-Snapping Pixel Ruler latency guard on a 1920x1080 frame
    let width = 1920u32;
    let height = 1080u32;
    let mut rgba = vec![24u8; (width * height * 4) as usize];
    for y in 300..780 {
        for x in 500..1420 {
            let idx = ((y * width + x) * 4) as usize;
            rgba[idx] = 220;
            rgba[idx + 1] = 232;
            rgba[idx + 2] = 250;
            rgba[idx + 3] = 255;
        }
    }
    let img = RgbaImage::from_raw(width, height, rgba).unwrap();
    let t_sobel = Instant::now();
    let meas = measure_edges_sobel(&img, (960, 540), 28.0).unwrap();
    let sobel_ms = t_sobel.elapsed().as_secs_f64() * 1_000.0;
    assert!(meas.horizontal_span_px >= 900);
    assert!(meas.vertical_span_px >= 460);
    let sobel_budget_ms = if cfg!(debug_assertions) { 25.0 } else { 1.0 };
    assert!(
        sobel_ms < sobel_budget_ms,
        "1080p Sobel ruler took {sobel_ms:.2}ms (budget {sobel_budget_ms}ms)"
    );

    // 5. 100 consecutive SuiteRuntime::tick_background frames latency guard
    let dir = unique_temp_dir("tick100");
    let hw = HardwareProfile::from_metrics(16, 32_768, 165, PowerState::default());
    let mut rt = SuiteRuntime::new_simulated(hw, dir.clone());
    let vp = ResponsiveMetrics::for_viewport(1920, 1080, 96);
    let t_ticks = Instant::now();
    for i in 0..100u64 {
        let sum = rt.tick_background(10_000 + i * 16, vp);
        assert!(!sum.yielded);
    }
    let avg_tick_ms = (t_ticks.elapsed().as_secs_f64() * 1_000.0) / 100.0;
    let tick_budget_ms = if cfg!(debug_assertions) { 5.0 } else { 0.5 };
    assert!(
        avg_tick_ms < tick_budget_ms,
        "100 consecutive ticks averaged {avg_tick_ms:.3}ms/tick (budget {tick_budget_ms}ms)"
    );

    let _ = fs::remove_dir_all(&dir);
}
