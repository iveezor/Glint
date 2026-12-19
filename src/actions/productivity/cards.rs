use super::*;
use crate::{
    suite::widgets_v2::{
        engine_v2::{ProWidgetKind as Kind, WidgetEngine2, WidgetId, WidgetProfile, WidgetStack},
        pro_widgets::{winhttp_https_get, GithubPulseWidget, StickyNoteWidget, WeatherRadarWidget},
        sdk_marketplace::{
            BindingSource, MarketplaceItemKind, SandboxValidator, WidgetManifest, WidgetNode,
        },
    },
    widget_art::StudioCard,
    widgets::CORE_MASK,
};
use std::sync::mpsc::{self, Receiver};
#[derive(Default)]
pub(super) struct Board {
    active: Option<WidgetProfile>,
    worker: Option<Receiver<Result<Download, String>>>,
    status: String,
    github_loaded: bool,
    next_sample: u64,
}

enum Download {
    Weather(WeatherRadarWidget),
    Github(GithubPulseWidget),
}
pub(super) fn load(app: &mut App) -> Result<(), String> {
    let widgets = &mut app.suite.widgets_v2;
    let config = WidgetEngine2::default_config_path();
    if config.exists() {
        widgets.engine = WidgetEngine2::load_from(&config).map_err(error)?;
    }
    app.actions.productivity.cards.active = Some(widgets.engine.active_profile());
    let path = StickyNoteWidget::default_path();
    widgets.pro_widgets.sticky_note = if path.exists() {
        StickyNoteWidget::load_from(&path).map_err(error)?
    } else {
        StickyNoteWidget::from_markdown("# Quick Notes\n")
    };
    widgets.marketplace.scan_installed();
    Ok(())
}
fn label(app: &App, widget: &WidgetId) -> String {
    match widget {
        WidgetId::Core(index) => crate::widget_art::NAMES
            .get(*index as usize)
            .unwrap_or(&"Card")
            .to_string(),
        WidgetId::Pro(k) => k.title().into(),
        WidgetId::Community(id) => app
            .suite
            .widgets_v2
            .marketplace
            .installed
            .get(id)
            .map_or_else(|| id.clone(), |m| m.name.clone()),
    }
}
pub(super) fn page(app: &App, id: FeatureId, _input: &str) -> Page {
    let widgets = &app.suite.widgets_v2;
    let engine = &widgets.engine;
    if id == F24WidgetMarketplace {
        let market = &widgets.marketplace;
        let mut p = Page::new(
            format!(
                "{} installed · declarative widgets · offline by default",
                market.installed.len()
            ),
            "Local .glintwidget path",
        );
        for (i, e) in market
            .catalog
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.kind == MarketplaceItemKind::Widget)
        {
            let verb = if market.installed.contains_key(&e.id) {
                "Reinstall"
            } else {
                "Install"
            };
            p.confirm(
                100 + i as u32,
                format!("{verb} {} · v{}", e.name, e.version),
                &e.summary,
            )
        }
        p.confirm(
            1,
            "Install local manifest",
            "Check schema and capabilities · replace matching ID",
        );
        for (i, e) in market.installed.values().enumerate() {
            p.row(
                1000 + i as u32,
                format!("Pin {}", e.name),
                format!("{} · {}", e.author, e.version),
            );
            p.confirm(
                2000 + i as u32,
                format!("Uninstall {}", e.name),
                "Remove from all profiles",
            );
        }
        return p;
    }
    let board = &app.actions.productivity.cards;
    let mut p = Page::new(
        format!(
            "{} · {} of 6 on desktop · {}",
            engine.active_profile().display_name(),
            app.s.widgets.enabled.count_ones(),
            board.status
        ),
        "Note, repository owner/name or latitude,longitude",
    );
    for (i, s) in engine.active_stacks().iter().enumerate() {
        let Some(active) = s.active_widget() else {
            continue;
        };
        let name = label(app, active);
        let action = if s.pinned { "Hide" } else { "Pin" };
        p.row(
            100 + i as u32,
            format!("{action} {name}"),
            format!("{} · {} cards", s.slot_id, s.cards.len()),
        );
        if s.cards.len() > 1 {
            p.row(
                1000 + i as u32,
                format!("Next card · {name}"),
                "Cycle this stack",
            );
        }
    }
    p.row(
        1,
        "Add checklist item",
        "Save the text above to Quick Notes",
    );
    p.confirm(
        2,
        "Fetch weather from Open-Meteo",
        "Use entered coordinates · one request",
    );
    p.confirm(
        3,
        "Fetch public GitHub activity",
        "Use owner/name · refresh CI and open pull requests",
    );
    p.row(4, "Desktop widget gallery", "Browse 24 built-in cards");
    for (i, profile) in WidgetProfile::ALL.into_iter().enumerate() {
        if profile != engine.active_profile() {
            p.row(
                10 + i as u32,
                format!("Switch to {}", profile.display_name()),
                "Restore this profile’s pinned cards",
            );
        }
    }
    for (i, k) in Kind::ALL.into_iter().enumerate() {
        if !engine
            .active_stacks()
            .iter()
            .any(|s| s.cards.contains(&WidgetId::Pro(k)))
        {
            p.row(
                30 + i as u32,
                format!("Add {}", k.title()),
                "Pin in this profile",
            );
        }
    }
    p
}
fn save(app: &mut App) -> Result<(), String> {
    let e = &app.suite.widgets_v2.engine;
    e.save_to(&WidgetEngine2::default_config_path())
        .map_err(error)?;
    app.actions.productivity.cards.active = Some(e.active_profile());
    sync(app);
    Ok(())
}
fn pin(app: &mut App, index: usize, on: bool) -> Reply {
    if on && app.s.widgets.enabled.count_ones() >= 6 {
        return Err("Remove a widget to free a slot".into());
    }
    let engine = &mut app.suite.widgets_v2.engine;
    engine.pin_stack(index, on)?;
    if let Err(e) = save(app) {
        let _ = app.suite.widgets_v2.engine.pin_stack(index, !on);
        return Err(e);
    }
    if on {
        let placed = app
            .s
            .widgets
            .studio
            .iter()
            .position(|row| row.index == index)
            .is_some_and(|n| app.widgets.visible() & (1 << (24 + n)) != 0);
        if !placed {
            app.suite.widgets_v2.engine.pin_stack(index, false)?;
            save(app)?;
            return Err("Unable to place this card. Free some desktop space.".into());
        }
    }
    Ok(if on {
        "Pinned to desktop"
    } else {
        "Hidden from desktop"
    }
    .into())
}
fn add(app: &mut App, id: WidgetId) -> Reply {
    if !app.suite.config.is_enabled(F07WidgetEngine) {
        return Err("Enable Widget Engine first".into());
    }
    let e = &mut app.suite.widgets_v2.engine;
    let pos = e.active_stacks().iter().position(|s| s.cards.contains(&id));
    let index = if let Some(i) = pos {
        if e.active_stacks()[i].pinned {
            return Ok("Already pinned".into());
        }
        i
    } else {
        let slot = match &id {
            WidgetId::Pro(k) => format!("pro-{}", k.id()),
            WidgetId::Community(slug) => format!("sdk-{slug}"),
            _ => return Err("Use the gallery".into()),
        };
        e.add_slot(WidgetStack::single(slot, id))?;
        e.active_slot_count() - 1
    };
    pin(app, index, true)
}
fn download(key: u32, input: &str) -> Result<Download, String> {
    if key == 2 {
        let (lat, lon) = input.split_once(',').ok_or("Enter latitude,longitude")?;
        let mut w = WeatherRadarWidget::default();
        w.location.latitude = lat.trim().parse().map_err(|_| "Invalid latitude")?;
        w.location.longitude = lon.trim().parse().map_err(|_| "Invalid longitude")?;
        if !(-90.0..=90.0).contains(&w.location.latitude)
            || !(-180.0..=180.0).contains(&w.location.longitude)
        {
            return Err("Coordinates out of range".into());
        }
        w.location.name = "Selected location".into();
        w.refresh_live()?;
        return Ok(Download::Weather(w));
    }
    let (owner, repo) = input.split_once('/').ok_or("Enter owner/name")?;
    if [owner, repo].iter().any(|s| {
        s.is_empty()
            || s.starts_with('.')
            || s.len() > 64
            || !s
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
    }) {
        return Err("Invalid repository".into());
    }
    let mut g = GithubPulseWidget::new(owner, repo);
    let fetch = |path: &str| {
        String::from_utf8(winhttp_https_get(
            "api.github.com",
            &format!("/repos/{owner}/{repo}/{path}"),
            None,
            4 * 1024 * 1024,
        )?)
        .map_err(error)
    };
    let runs = fetch("actions/runs?per_page=1")?;
    let prs = fetch("pulls?state=open&per_page=100")?;
    g.apply_payloads(Some(&runs), Some(&prs), None)?;
    Ok(Download::Github(g))
}
pub(super) fn run(app: &mut App, id: FeatureId, key: u32, input: &str) -> Reply {
    if id == F24WidgetMarketplace {
        let market = &mut app.suite.widgets_v2.marketplace;
        if key == 1 {
            let raw = read_text(&path(input, "glintwidget")?, 256 * 1024)?;
            let m = market.install_manifest_json(&raw, None).map_err(error)?;
            return Ok(format!(
                "Installed {} · select Pin to show on desktop",
                m.name
            ));
        }
        if (100..1000).contains(&key) {
            let id = market
                .catalog
                .entries
                .get((key - 100) as usize)
                .ok_or("Unknown widget")?
                .id
                .clone();
            let m = market.install_from_catalog(&id, false).map_err(error)?;
            return Ok(format!(
                "Installed {} · select Pin to show on desktop",
                m.name
            ));
        }
        let pos = key
            .checked_sub(if key >= 2000 { 2000 } else { 1000 })
            .ok_or("Invalid selection")?;
        let id = market
            .installed
            .keys()
            .nth(pos as usize)
            .ok_or("Widget changed")?
            .clone();
        if key >= 2000 {
            market.uninstall_widget(&id).map_err(error)?;
            app.suite.widgets_v2.engine.forget_community_card(&id);
            save(app)?;
            return Ok("Removed widget".into());
        }
        return add(app, WidgetId::Community(id));
    }
    let widgets = &mut app.suite.widgets_v2;
    match key {
        1 => {
            if input.is_empty() {
                return Err("Type a note first".into());
            }
            let mut note = widgets.pro_widgets.sticky_note.clone();
            note.add_checklist_item(input);
            note.save_atomic(&StickyNoteWidget::default_path())
                .map_err(error)?;
            widgets.pro_widgets.sticky_note = note;
        }
        2 | 3 => {
            let board = &mut app.actions.productivity.cards;
            if board.worker.is_some() {
                return Err("A refresh is still running".into());
            }
            let (tx, rx) = mpsc::channel();
            let text = input.to_owned();
            std::thread::Builder::new()
                .name("glint-widget-feed".into())
                .spawn(move || {
                    let _ = tx.send(download(key, &text));
                })
                .map_err(error)?;
            board.status = "Refreshing…".into();
            board.worker = Some(rx);
            return Ok("Refreshing…".into());
        }
        4 => {
            app.open_widgets().map_err(error)?;
            return Ok("Widget gallery".into());
        }
        10..=14 => widgets
            .engine
            .switch_profile(WidgetProfile::ALL[(key - 10) as usize]),
        30..=37 => return add(app, WidgetId::Pro(Kind::ALL[(key - 30) as usize])),
        100..=999 => {
            let i = (key - 100) as usize;
            let current = widgets
                .engine
                .active_stacks()
                .get(i)
                .ok_or("Card changed")?
                .pinned;
            return pin(app, i, !current);
        }
        1000.. => {
            widgets.engine.cycle_stack_at((key - 1000) as usize)?;
        }
        _ => return Err("Choose a card".into()),
    }
    save(app)?;
    Ok("Updated desktop widgets".into())
}

pub(crate) fn studio_click(app: &mut App, slot: usize, remove: bool) -> Reply {
    let index = app.s.widgets.studio.get(slot).ok_or("Card changed")?.index;
    if remove {
        return pin(app, index, false);
    }
    let engine = &mut app.suite.widgets_v2.engine;
    let stack = engine.active_stacks().get(index).ok_or("Card changed")?;
    if stack.cards.len() > 1 {
        engine.cycle_stack_at(index)?;
        save(app)?;
    } else {
        let id = match stack.active_widget() {
            Some(WidgetId::Community(_)) => F24WidgetMarketplace,
            Some(WidgetId::Pro(Kind::FocusStreak)) => F25FocusStudio,
            Some(WidgetId::Pro(Kind::CloudAgenda)) => F23CalendarSync,
            _ => F07WidgetEngine,
        };
        app.wake(true).map_err(error)?;
        app.run_suite_feature(id).map_err(error)?;
    }
    Ok("Updated card".into())
}
fn describe(app: &App, stack: &WidgetStack, index: usize) -> Option<StudioCard> {
    let w = stack.active_widget()?;
    let mut card = StudioCard {
        index,
        title: label(app, w),
        ..Default::default()
    };
    if stack.cards.len() > 1 {
        card.position = format!("{}/{}", stack.active_index + 1, stack.cards.len())
    }
    let p = &app.suite.widgets_v2.pro_widgets;
    match w {
        WidgetId::Core(id) => card.core = Some(*id as usize),
        WidgetId::Community(id) => {
            if !app.suite.config.is_enabled(F24WidgetMarketplace) {
                return None;
            }
            let manifest = app.suite.widgets_v2.marketplace.installed.get(id)?;
            render_node(app, manifest, &manifest.root, &mut card)
        }
        WidgetId::Pro(k) => {
            card.lines = match k {
                Kind::WeatherRadar => p
                    .weather
                    .snapshot
                    .as_ref()
                    .map(|s| {
                        vec![
                            p.weather.format_temp(s.current_temp_c),
                            s.condition_label.clone(),
                            format!("UV {:.1} · Open-Meteo", s.uv_index_now),
                        ]
                    })
                    .unwrap_or_else(|| {
                        vec![
                            "Set a location".into(),
                            "Choose Fetch weather in Studio".into(),
                        ]
                    }),
                Kind::GpuTelemetry => p
                    .gpu
                    .latest
                    .as_ref()
                    .map(|s| {
                        card.gauge = Some(s.vram_usage_ratio);
                        vec![s.vram_summary(), s.adapter_name.clone()]
                    })
                    .unwrap_or_else(|| vec!["Telemetry unavailable".into()]),
                Kind::GithubPulse if app.actions.productivity.cards.github_loaded => {
                    let g = &p.github.snapshot;
                    vec![
                        format!("{}/{}", g.owner, g.repo),
                        g.ci_status.badge_label().into(),
                        format!(
                            "{} open PRs{}",
                            g.open_prs,
                            if g.open_prs == 100 { " or more" } else { "" }
                        ),
                    ]
                }
                Kind::GithubPulse => vec![
                    "Choose a repository".into(),
                    "Fetch public activity in Studio".into(),
                ],
                Kind::CloudAgenda => {
                    let cal = &app.suite.productivity.calendar;
                    if cal.enabled {
                        cal.upcoming_events(now_epoch_secs(), 3)
                            .iter()
                            .map(|e| {
                                format!("{}  {}", super::agenda::when(e.start_epoch_s), e.summary)
                            })
                            .collect()
                    } else {
                        vec!["Calendar disabled".into()]
                    }
                }
                Kind::StickyNote => p
                    .sticky_note
                    .to_markdown()
                    .lines()
                    .rev()
                    .filter(|s| !s.trim().is_empty() && !s.starts_with("# "))
                    .take(3)
                    .map(String::from)
                    .collect(),
                Kind::NetworkNvme => {
                    let net = &p.network_nvme;
                    let mut rows = vec![format!(
                        "↓ {:.1}   ↑ {:.1} Mbps",
                        net.current.down_mbps, net.current.up_mbps
                    )];
                    rows.extend(
                        net.drives
                            .iter()
                            .take(2)
                            .map(|d| format!("{} · {:.0} GB free", d.letter, d.free_gb())),
                    );
                    rows
                }
                Kind::WorldClocksScrubber => p
                    .world_clocks
                    .evaluate_at(now_epoch_secs())
                    .iter()
                    .map(|r| format!("{}  {}", r.formatted_24h, r.city))
                    .collect(),
                Kind::FocusStreak => {
                    let f = &app.suite.productivity.focus;
                    let a = f.analytics.weekly_analytics(now_epoch_secs() / 86400);
                    card.gauge = Some(a.completion_rate);
                    vec![
                        format!("{} min this week", a.total_week_minutes),
                        format!("{} day streak", a.current_streak_days),
                        format!(
                            "{:?} · {} min",
                            f.phase,
                            f.remaining_secs(now_epoch_secs()).div_ceil(60)
                        ),
                    ]
                }
            }
        }
    }
    if card.lines.is_empty() {
        card.lines.push("Nothing scheduled".into())
    }
    Some(card)
}
fn render_node(app: &App, manifest: &WidgetManifest, node: &WidgetNode, card: &mut StudioCard) {
    let market = &app.suite.widgets_v2.marketplace;
    let value = |key: &str| {
        let Some(b) = manifest.data_bindings.iter().find(|b| b.key == key) else {
            return String::new();
        };
        match &b.source {
            BindingSource::Static { value } => Some(value.clone()),
            BindingSource::GpuMetric { field } => app
                .suite
                .widgets_v2
                .pro_widgets
                .gpu
                .latest
                .as_ref()
                .and_then(|s| match field.as_str() {
                    "vram_ratio" => Some(format!("{:.2}", s.vram_usage_ratio)),
                    "temp_c" => s.temp_c.map(|t| format!("{t:.0}")),
                    "gpu_load_pct" => s.gpu_load_pct.map(|t| t.to_string()),
                    _ => None,
                }),
            BindingSource::LocalTextFile { relative_path } => {
                let root = market.install_dir().join("data").join(&manifest.id);
                root.canonicalize().ok().and_then(|base| {
                    let path = SandboxValidator::resolve_sandboxed_file(&base, relative_path)
                        .ok()?
                        .canonicalize()
                        .ok()?;
                    if !path.starts_with(base) {
                        return None;
                    }
                    read_text(&path, 32768).ok()
                })
            }
            BindingSource::HttpJson { .. } => Some("Online binding disabled".into()),
        }
        .unwrap_or_else(|| b.fallback.clone())
    };
    match node {
        WidgetNode::Stack { children, .. } | WidgetNode::Row { children, .. } => {
            for child in children {
                render_node(app, manifest, child, card)
            }
        }
        WidgetNode::Text { value, .. } => card.lines.push(value.clone()),
        WidgetNode::Metric {
            label,
            value_binding,
            unit,
            ..
        } => card
            .lines
            .push(format!("{label} · {}{unit}", value(value_binding))),
        WidgetNode::RadialGauge {
            value_binding,
            max,
            label,
            ..
        } => {
            if let Ok(v) = value(value_binding).parse::<f32>() {
                let ratio = (v / max.max(f32::EPSILON)).clamp(0., 1.);
                card.gauge = Some(ratio);
                card.lines.push(format!("{label} · {:.0}%", ratio * 100.));
            }
        }
        WidgetNode::List {
            items_binding,
            max_items,
            empty_text,
        } => {
            let items = value(items_binding);
            if items.is_empty() {
                card.lines.push(empty_text.clone())
            } else {
                card.lines
                    .extend(items.lines().take(*max_items).map(String::from))
            }
        }
        WidgetNode::Sparkline { series_binding, .. } => card.lines.push(value(series_binding)),
        WidgetNode::Button { .. } => {}
    }
}
fn sync(app: &mut App) {
    if app.widgets.editing() {
        return;
    }
    let classic = app.s.widgets.enabled & CORE_MASK;
    let capacity = 6_usize.saturating_sub(classic.count_ones() as usize);
    let cards = if app.suite.config.is_enabled(F07WidgetEngine) {
        app.suite
            .widgets_v2
            .engine
            .active_stacks()
            .iter()
            .enumerate()
            .filter(|(_, s)| s.pinned)
            .filter_map(|(i, s)| describe(app, s, i))
            .take(capacity)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let mask = classic | (((1u32 << cards.len()) - 1) << 24);
    let changed = cards != app.s.widgets.studio;
    if changed {
        app.s.widgets.studio = cards;
    }
    if app.s.widgets.enabled != mask {
        app.s.widgets.enabled = mask;
        app.widgets.sync(app.v.hwnd, &app.v.scene, &app.s, mask);
        app.arrange_icons();
    }
    if changed {
        app.repaint_widgets(mask & !CORE_MASK)
    }
}
pub(super) fn tick(app: &mut App, now_ms: u64) {
    let board = &mut app.actions.productivity.cards;
    if let Some(rx) = &board.worker {
        match rx.try_recv() {
            Ok(result) => {
                let p = &mut app.suite.widgets_v2.pro_widgets;
                board.status = match result {
                    Ok(Download::Weather(w)) => {
                        p.weather = w;
                        "Weather updated".into()
                    }
                    Ok(Download::Github(g)) => {
                        p.github = g;
                        board.github_loaded = true;
                        "Repository updated".into()
                    }
                    Err(e) => e,
                };
                board.worker = None;
                app.actions.refresh = true;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                board.worker = None;
                board.status = "Refresh interrupted".into();
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
    let widgets = &mut app.suite.widgets_v2;
    if board.active != Some(widgets.engine.active_profile())
        && !app
            .actions
            .productivity
            .load_errors
            .contains_key(&F07WidgetEngine)
        && widgets
            .engine
            .save_to(&WidgetEngine2::default_config_path())
            .is_ok()
    {
        board.active = Some(widgets.engine.active_profile());
    }
    if now_ms >= board.next_sample
        && app.suite.config.is_enabled(F07WidgetEngine)
        && widgets.engine.active_stacks().iter().any(|s| {
            s.pinned
                && matches!(
                    s.active_widget(),
                    Some(
                        WidgetId::Pro(Kind::GpuTelemetry | Kind::NetworkNvme)
                            | WidgetId::Community(_)
                    )
                )
        })
    {
        board.next_sample = now_ms + 5000;
        widgets.pro_widgets.refresh_local_telemetry();
    }
    sync(app)
}
