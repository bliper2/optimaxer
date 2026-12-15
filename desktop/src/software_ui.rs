use crate::kit;
use crate::theme::{self, Tone, semibold, tokens};
use crate::winget::{self, Action, InstalledPackage, Package};
use crate::winget_icons;
use egui::{Align, FontId, Layout, RichText, Ui};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

struct PendingAction {
    action: Action,
    package: Option<Package>,
}

/// Several packages for one action, run one after another, in one visible WinGet console.
struct PendingBatch {
    action: Action,
    packages: Vec<Package>,
}

enum BatchMsg {
    Started {
        index: usize,
        total: usize,
        name: String,
    },
    Finished(Vec<(String, Result<i32, String>)>),
}

pub struct SoftwareUi {
    selected: BTreeSet<String>,
    pending_batch: Option<PendingBatch>,
    batch_rx: Option<Receiver<BatchMsg>>,
    batch_cancel: Arc<AtomicBool>,
    batch_progress: Option<(usize, usize, String)>,
    packages: Vec<Package>,
    catalog_error: Option<String>,
    pub query: String,
    category: String,
    installed_only: bool,
    installed: HashMap<String, InstalledPackage>,
    has_checked: bool,
    refresh_rx: Option<Receiver<Result<HashMap<String, InstalledPackage>, String>>>,
    busy: Option<String>,
    operation_rx: Option<Receiver<Result<i32, String>>>,
    message: Option<(bool, String)>,
    pending: Option<PendingAction>,
    icon_attempts: HashMap<String, usize>,
    icon_failures: HashSet<String>,
    remote_icons_enabled: bool,
}

impl SoftwareUi {
    pub fn new() -> Self {
        let screenshot_mode = std::env::var_os("OPTIMAXER_SHOTS").is_some();
        let load_icons_in_screenshot = crate::shots::load_icons_in_screenshot();
        let (packages, catalog_error) = match winget::catalog() {
            Ok(packages) => (packages, None),
            Err(error) => (Vec::new(), Some(error)),
        };
        Self {
            selected: BTreeSet::new(),
            pending_batch: None,
            batch_rx: None,
            batch_cancel: Arc::new(AtomicBool::new(false)),
            batch_progress: None,
            packages,
            catalog_error,
            query: String::new(),
            category: "All".into(),
            installed_only: false,
            installed: HashMap::new(),
            has_checked: false,
            refresh_rx: None,
            busy: None,
            operation_rx: None,
            message: None,
            pending: None,
            icon_attempts: HashMap::new(),
            icon_failures: HashSet::new(),
            remote_icons_enabled: !screenshot_mode || load_icons_in_screenshot,
        }
    }

    pub fn categories(&self) -> Vec<(String, usize)> {
        let mut counts = BTreeMap::new();
        for package in &self.packages {
            *counts.entry(package.category.clone()).or_insert(0usize) += 1;
        }
        counts.into_iter().collect()
    }

    pub fn status_line(&self) -> String {
        if let Some((index, total, name)) = &self.batch_progress {
            return if *index == 0 {
                format!("WinGet: starting {total} app(s)")
            } else {
                format!("WinGet: {index} of {total}, {name}")
            };
        }
        if let Some(operation) = &self.busy {
            return format!("WinGet: {operation}");
        }
        if self.refresh_rx.is_some() {
            return "WinGet: checking installed package IDs".into();
        }
        if self.has_checked {
            format!("WinGet: {} package IDs recognized", self.installed.len())
        } else {
            "WinGet: installed status not checked".into()
        }
    }

    pub fn set_installed_only(&mut self, installed_only: bool) {
        self.installed_only = installed_only;
        self.category = "All".into();
    }

    pub fn select_category(&mut self, category: &str) {
        self.category = category.into();
        self.installed_only = false;
    }

    pub fn tick(&mut self, ctx: &egui::Context) {
        self.poll_batch(ctx);
        if let Some(rx) = &self.refresh_rx {
            match rx.try_recv() {
                Ok(result) => {
                    self.refresh_rx = None;
                    match result {
                        Ok(installed) => {
                            let count = installed.len();
                            self.installed = installed;
                            self.has_checked = true;
                            self.message.get_or_insert_with(|| {
                                (
                                    true,
                                    format!("WinGet reported {count} installed package entries."),
                                )
                            });
                        }
                        Err(error) => {
                            let summary = self
                                .message
                                .take()
                                .map(|(_, text)| text + " ")
                                .unwrap_or_default();
                            self.message = Some((false, format!("{summary}{error}")));
                        }
                    }
                    ctx.request_repaint();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(100))
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.refresh_rx = None;
                    self.message = Some((
                        false,
                        "WinGet status worker stopped without returning a result.".into(),
                    ));
                }
            }
        }
        if let Some(rx) = &self.operation_rx {
            match rx.try_recv() {
                Ok(result) => {
                    self.operation_rx = None;
                    let label = self.busy.take().unwrap_or_else(|| "WinGet".into());
                    self.message = Some(match result {
                        Ok(0) => (
                            true,
                            format!(
                                "{label} finished. Refresh installed status to verify the result."
                            ),
                        ),
                        Ok(code) => (
                            false,
                            format!(
                                "{label} exited with code {code}. Review the WinGet console for details."
                            ),
                        ),
                        Err(error) => (false, error),
                    });
                    ctx.request_repaint();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(100))
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.operation_rx = None;
                    self.busy = None;
                    self.message = Some((
                        false,
                        "WinGet operation worker stopped without returning a result.".into(),
                    ));
                }
            }
        }
    }

    pub fn refresh(&mut self, ctx: &egui::Context) {
        if self.refresh_rx.is_some() || self.operation_rx.is_some() || self.batch_rx.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(winget::installed_packages());
            repaint.request_repaint();
        });
        self.refresh_rx = Some(rx);
        self.message = None;
    }

    fn request(&mut self, action: Action, package: Option<&Package>) {
        self.pending = Some(PendingAction {
            action,
            package: package.cloned(),
        });
    }

    fn can_run_action(&self) -> bool {
        self.refresh_rx.is_none() && self.operation_rx.is_none() && self.batch_rx.is_none()
    }

    fn start_batch(&mut self, ctx: &egui::Context, batch: PendingBatch) {
        let (tx, rx) = channel();
        let repaint = ctx.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        self.batch_cancel = cancel.clone();
        let PendingBatch { action, packages } = batch;
        let total = packages.len();
        std::thread::spawn(move || {
            let mut results = Vec::new();
            let mut console = match winget::BatchConsole::open(action) {
                Ok(console) => console,
                Err(error) => {
                    let _ = tx.send(BatchMsg::Finished(vec![(
                        "Batch console".into(),
                        Err(error.to_string()),
                    )]));
                    repaint.request_repaint();
                    return;
                }
            };
            for (index, package) in packages.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let _ = tx.send(BatchMsg::Started {
                    index: index + 1,
                    total,
                    name: package.name.clone(),
                });
                repaint.request_repaint();
                match console.run(&package.id) {
                    Ok(outcome) => results.push((package.name.clone(), outcome)),
                    Err(error) => {
                        results.push((package.name.clone(), Err(error.to_string())));
                        break;
                    }
                }
            }
            let _ = tx.send(BatchMsg::Finished(results));
            repaint.request_repaint();
        });
        self.batch_progress = Some((0, total, String::new()));
        self.batch_rx = Some(rx);
        self.message = Some((true, "Your selected apps share one WinGet console. Review each prompt there; Optimaxer does not accept package agreements or suppress installer UI.".into()));
    }

    fn poll_batch(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.batch_rx else { return };
        let finished;
        loop {
            match rx.try_recv() {
                Ok(BatchMsg::Started { index, total, name }) => {
                    self.batch_progress = Some((index, total, name));
                }
                Ok(BatchMsg::Finished(results)) => {
                    finished = Some(results);
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(150));
                    return;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    finished = Some(Vec::new());
                    break;
                }
            }
        }
        if let Some(results) = finished {
            self.batch_rx = None;
            let total = self.batch_progress.take().map_or(0, |(_, total, _)| total);
            let ok = results.iter().filter(|(_, r)| matches!(r, Ok(0))).count();
            let failed: Vec<String> = results
                .iter()
                .filter_map(|(name, r)| match r {
                    Ok(0) => None,
                    Ok(code) => Some(format!("{name} (exit code {code})")),
                    Err(error) => Some(format!("{name} ({error})")),
                })
                .collect();
            let summary = if failed.is_empty() {
                format!("{ok} of {total} packages finished with exit code 0.")
            } else {
                format!(
                    "{ok} of {total} packages finished with exit code 0. Errors: {}. Review the WinGet console for details.",
                    failed.join(", ")
                )
            };
            let summary = if results.len() < total {
                format!(
                    "{summary} Batch stopped with {} unattempted.",
                    total - results.len()
                )
            } else {
                summary
            };
            self.selected.clear();
            self.refresh(ctx);
            self.message = Some((failed.is_empty() && ok == total, summary));
        }
    }

    fn package_icon(&mut self, ui: &mut Ui, package: &Package) {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(38.0, 38.0), egui::Sense::hover());
        let t = tokens(ui.ctx());
        let radius = egui::CornerRadius::same(t.ctl_radius());
        ui.painter().rect_filled(rect, radius, t.surface2);
        let letter = package
            .name
            .chars()
            .next()
            .unwrap_or('?')
            .to_uppercase()
            .to_string();
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            letter,
            FontId::new(17.0, semibold()),
            t.text,
        );
        if !ui.is_rect_visible(rect)
            || !self.remote_icons_enabled
            || self.icon_failures.contains(&package.id)
        {
            return;
        }
        let urls = winget_icons::candidates(package);
        let mut index = *self.icon_attempts.get(&package.id).unwrap_or(&0);
        while let Some(url) = urls.get(index) {
            match ui.ctx().try_load_texture(
                url,
                egui::TextureOptions::LINEAR,
                egui::load::SizeHint::Size {
                    width: 48,
                    height: 48,
                    maintain_aspect_ratio: true,
                },
            ) {
                Ok(egui::load::TexturePoll::Pending { .. }) => {
                    self.icon_attempts.insert(package.id.clone(), index);
                    return;
                }
                Ok(egui::load::TexturePoll::Ready { texture }) => {
                    egui::Image::from_texture(texture)
                        .fit_to_exact_size(rect.size())
                        .corner_radius(radius)
                        .paint_at(ui, rect);
                    return;
                }
                Err(_) => {
                    index += 1;
                    self.icon_attempts.insert(package.id.clone(), index);
                    ui.ctx().request_repaint();
                }
            }
        }
        self.icon_failures.insert(package.id.clone());
    }

    fn start_operation(&mut self, ctx: &egui::Context, pending: PendingAction) {
        let id = pending.package.as_ref().map(|package| package.id.clone());
        let label = match (&pending.package, pending.action) {
            (Some(package), action) => format!("{} {}", action.label(), package.name),
            (None, Action::UpgradeAll) => "Upgrade all WinGet apps".into(),
            _ => "Run WinGet operation".into(),
        };
        let (tx, rx) = channel();
        let repaint = ctx.clone();
        let action = pending.action;
        std::thread::spawn(move || {
            let _ = tx.send(winget::run_visible(action, id.as_deref()));
            repaint.request_repaint();
        });
        self.busy = Some(label);
        self.operation_rx = Some(rx);
        self.message = Some((true, "WinGet opened in a separate console. Review its prompts there; Optimaxer does not accept package agreements or suppress installer UI.".into()));
    }

    pub fn navigation(&mut self, ui: &mut Ui) {
        let count = self.packages.len();
        if kit::nav_item(
            ui,
            !self.installed_only && self.category == "All",
            "WinGet catalog",
            Some(&count.to_string()),
        )
        .clicked()
        {
            self.select_category("All");
        }
        if kit::nav_item(
            ui,
            self.installed_only,
            "Installed",
            Some(&self.installed.len().to_string()),
        )
        .clicked()
        {
            self.set_installed_only(true);
        }
        let categories = self.categories();
        for (name, count) in categories {
            if kit::nav_item(
                ui,
                !self.installed_only && self.category == name,
                &name,
                Some(&count.to_string()),
            )
            .clicked()
            {
                self.select_category(&name);
            }
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let t = tokens(ctx);
        let compact = ui.available_width() < 680.0;
        let mut header_actions = |ui: &mut Ui| {
            if kit::secondary(
                ui,
                if self.refresh_rx.is_some() {
                    "Checking…"
                } else {
                    "Refresh installed"
                },
                self.refresh_rx.is_none() && self.operation_rx.is_none(),
            )
            .clicked()
            {
                self.refresh(ctx);
            }
            if kit::ghost(
                ui,
                "Upgrade all",
                self.can_run_action() && !self.packages.is_empty(),
            )
            .clicked()
            {
                self.request(Action::UpgradeAll, None);
            }
        };
        if compact {
            kit::page_header(
                ui,
                "WinGet",
                "Install, upgrade and remove curated Windows apps with the system package manager.",
            );
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    header_actions(ui);
                });
            });
        } else {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    kit::page_header(
                        ui,
                        "WinGet",
                        "Install, upgrade and remove curated Windows apps with the system package manager.",
                    );
                    ui.label(RichText::new("App icons load from the web as needed; missing icons use initials. Installers run in a visible console. Review source agreements and installer prompts. WinGet export may miss installed apps.").size(theme::T_SMALL).color(t.muted));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    header_actions(ui);
                });
            });
        }
        if compact {
            ui.label(RichText::new("App icons load from the web as needed; missing icons use initials. Installers run in a visible console. Review source agreements and installer prompts. WinGet export may miss installed apps.").size(theme::T_SMALL).color(t.muted));
        }
        ui.add_space(theme::S2);
        if let Some(error) = &self.catalog_error {
            kit::empty_state(ui, "WinGet catalog unavailable", error);
            return;
        }
        if let Some((success, message)) = &self.message {
            let color = if *success { t.good } else { t.bad };
            ui.add(
                egui::Label::new(RichText::new(message).size(theme::T_SMALL).color(color)).wrap(),
            );
            ui.add_space(theme::S1);
        }
        if let Some((index, total, name)) = self.batch_progress.clone() {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(14.0));
                let line = if index == 0 {
                    format!("Starting {total} app(s)…")
                } else {
                    format!("{index} of {total}: {name}")
                };
                ui.label(RichText::new(line).color(t.text));
                if kit::secondary(
                    ui,
                    "Stop after this one",
                    !self.batch_cancel.load(Ordering::Relaxed),
                )
                .clicked()
                {
                    self.batch_cancel.store(true, Ordering::Relaxed);
                }
            });
            ui.add_space(theme::S1);
        }
        if let Some(operation) = &self.busy {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(14.0));
                ui.label(RichText::new(operation).color(t.text));
                ui.label(RichText::new("Use the separate WinGet console for prompts. Close it only if you intend to stop the package operation.").size(theme::T_CAPTION).color(t.muted));
            });
            ui.add_space(theme::S1);
        }
        if self.installed_only && !self.has_checked {
            kit::empty_state(
                ui,
                "Installed status not checked",
                "Refresh installed to ask WinGet which curated packages it can match on this PC.",
            );
            return;
        }
        let query = self.query.trim().to_lowercase();
        let visible = self
            .packages
            .iter()
            .filter(|package| {
                let in_category = self.category == "All" || package.category == self.category;
                let installed = winget::installed_package(&self.installed, &package.id).is_some();
                let in_state = !self.installed_only || installed;
                let in_query = query.is_empty()
                    || package.name.to_lowercase().contains(&query)
                    || package.id.to_lowercase().contains(&query)
                    || package.category.to_lowercase().contains(&query)
                    || package.domain.to_lowercase().contains(&query);
                in_category && in_state && in_query
            })
            .cloned()
            .collect::<Vec<_>>();
        ui.horizontal(|ui| {
            let heading = if self.installed_only {
                "Installed curated packages"
            } else if self.category == "All" {
                "Catalog"
            } else {
                &self.category
            };
            ui.label(
                RichText::new(heading)
                    .font(FontId::new(theme::T_HEADING, semibold()))
                    .color(t.text),
            );
            ui.label(
                RichText::new(format!("{} shown", visible.len()))
                    .size(theme::T_SMALL)
                    .color(t.subtle),
            );
            if self.has_checked {
                ui.label(
                    RichText::new(format!(
                        "{} package IDs recognized by WinGet",
                        self.installed.len()
                    ))
                    .size(theme::T_SMALL)
                    .color(t.muted),
                );
            } else {
                ui.label(
                    RichText::new("Installed status not checked")
                        .size(theme::T_SMALL)
                        .color(t.muted),
                );
            }
        });
        if visible.is_empty() {
            let (title, detail) = if self.installed_only {
                (
                    "No recognized apps found",
                    "WinGet export may omit apps it cannot match. This is not a full inventory of installed Windows software.",
                )
            } else {
                ("No apps match", "Try another name, package ID or category.")
            };
            kit::empty_state(ui, title, detail);
            return;
        }
        let is_installed =
            |ui_self: &Self, id: &str| winget::installed_package(&ui_self.installed, id).is_some();
        let picked: Vec<Package> = self
            .packages
            .iter()
            .filter(|p| self.selected.contains(&p.id))
            .cloned()
            .collect();
        let to_install: Vec<Package> = picked
            .iter()
            .filter(|p| !is_installed(self, &p.id))
            .cloned()
            .collect();
        let to_upgrade: Vec<Package> = picked
            .iter()
            .filter(|p| is_installed(self, &p.id))
            .cloned()
            .collect();
        let shown_not_installed: Vec<String> = visible
            .iter()
            .filter(|p| !is_installed(self, &p.id))
            .map(|p| p.id.clone())
            .collect();
        let mut batch_request: Option<PendingBatch> = None;
        ui.horizontal_wrapped(|ui| {
            if !picked.is_empty() {
                kit::chip(ui, &format!("{} selected", picked.len()), Tone::Brand);
            }
            if kit::primary(
                ui,
                &format!("Install selected ({})", to_install.len()),
                self.can_run_action() && !to_install.is_empty(),
            )
            .clicked()
            {
                batch_request = Some(PendingBatch {
                    action: Action::Install,
                    packages: to_install.clone(),
                });
            }
            if !to_upgrade.is_empty()
                && kit::secondary(
                    ui,
                    &format!("Upgrade selected ({})", to_upgrade.len()),
                    self.can_run_action(),
                )
                .clicked()
            {
                batch_request = Some(PendingBatch {
                    action: Action::Upgrade,
                    packages: to_upgrade.clone(),
                });
            }
            if kit::ghost(
                ui,
                &format!(
                    "Select all shown not installed ({})",
                    shown_not_installed.len()
                ),
                !shown_not_installed.is_empty(),
            )
            .clicked()
            {
                self.selected.extend(shown_not_installed.iter().cloned());
            }
            if kit::ghost(ui, "Clear selection", !self.selected.is_empty()).clicked() {
                self.selected.clear();
            }
        });
        ui.add_space(theme::S1);
        let mut requested = None;
        let mut open_error = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for package in &visible {
                    let installed =
                        winget::installed_package(&self.installed, &package.id).cloned();
                    let chosen = self.selected.contains(&package.id);
                    kit::row(ui, ("winget-package", &package.id), chosen, |ui| {
                        ui.horizontal(|ui| {
                            let mut on = chosen;
                            let tick = ui.add_enabled(
                                self.can_run_action(),
                                egui::Checkbox::without_text(&mut on),
                            );
                            tick.widget_info(|| {
                                egui::WidgetInfo::selected(
                                    egui::Role::CheckBox,
                                    true,
                                    on,
                                    format!("Select {}", package.name),
                                )
                            });
                            if tick.changed() {
                                if on {
                                    self.selected.insert(package.id.clone());
                                } else {
                                    self.selected.remove(&package.id);
                                }
                            }
                            self.package_icon(ui, package);
                            ui.add_space(theme::S2);
                            ui.vertical(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&package.name)
                                            .font(FontId::new(theme::T_BODY, semibold()))
                                            .color(t.text),
                                    )
                                    .truncate(),
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "{}  ·  {}",
                                        package.id, package.category
                                    ))
                                    .size(theme::T_CAPTION)
                                    .color(t.muted),
                                );
                            });
                            // status and actions sit in one right-aligned column, so every row lines up whatever
                            // the package name's length; right-to-left, so they are added last item first
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if !package.website.is_empty()
                                        && kit::ghost(ui, "Website", true)
                                            .on_hover_text(&package.website)
                                            .clicked()
                                        && let Err(error) = open::that(&package.website)
                                    {
                                        open_error = Some(format!(
                                            "Could not open the publisher website: {error}"
                                        ));
                                    }
                                    if let Some(installed) = &installed {
                                        let version = installed
                                            .version
                                            .as_deref()
                                            .unwrap_or("Version not reported");
                                        if kit::ghost(ui, "Uninstall", self.can_run_action())
                                            .clicked()
                                        {
                                            requested = Some((Action::Uninstall, package.clone()));
                                        }
                                        if kit::secondary(ui, "Upgrade", self.can_run_action())
                                            .clicked()
                                        {
                                            requested = Some((Action::Upgrade, package.clone()));
                                        }
                                        kit::chip(
                                            ui,
                                            &format!("Installed · {version}"),
                                            Tone::Good,
                                        );
                                    } else {
                                        if kit::primary(ui, "Install", self.can_run_action())
                                            .clicked()
                                        {
                                            requested = Some((Action::Install, package.clone()));
                                        }
                                        // before the first check there is no status to report, so no chip
                                        if self.has_checked {
                                            kit::chip(ui, "Not installed", Tone::Neutral);
                                        }
                                    }
                                },
                            );
                        });
                    });
                }
            });
        if let Some((action, package)) = requested {
            self.request(action, Some(&package));
        }
        if let Some(batch) = batch_request {
            self.pending_batch = Some(batch);
        }
        if let Some(error) = open_error {
            self.message = Some((false, error));
        }
        self.confirm_action(ctx);
        self.confirm_batch(ctx);
    }

    fn confirm_batch(&mut self, ctx: &egui::Context) {
        let Some(batch) = &self.pending_batch else {
            return;
        };
        let action = batch.action;
        let commands: Vec<Result<String, String>> = batch
            .packages
            .iter()
            .map(|p| {
                winget::command_args(action, Some(&p.id))
                    .map(|args| format!("winget.exe {}", args.join(" ")))
            })
            .collect();
        let count = batch.packages.len();
        let all_valid = commands.iter().all(Result::is_ok);
        let mut run = false;
        let mut cancel = false;
        egui::Modal::new(egui::Id::NULL.with("winget-batch-confirm")).show(ctx, |ui| {
            let t = tokens(ctx);
            ui.set_width(520.0);
            ui.label(
                RichText::new(format!("{} {count} app{}?", action.label(), if count == 1 { "" } else { "s" }))
                    .font(FontId::new(theme::T_TITLE, semibold()))
                    .color(t.text),
            );
            ui.add_space(theme::S2);
            ui.add(
                egui::Label::new(
                    RichText::new("WinGet runs the selected apps one at a time in one terminal. Each installer may ask for administrator approval, show agreements to read, or need a restart. You can stop after the current app.")
                        .color(t.muted),
                )
                .wrap(),
            );
            ui.add_space(theme::S2);
            egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                for command in &commands {
                    match command {
                        Ok(command) => ui.label(RichText::new(command).monospace().size(theme::T_CAPTION).color(t.text)),
                        Err(error) => ui.label(RichText::new(error).color(t.bad)),
                    };
                }
            });
            ui.add_space(theme::S3);
            ui.horizontal(|ui| {
                if kit::primary(ui, &format!("Start {count}"), all_valid && self.can_run_action()).clicked() {
                    run = true;
                }
                if kit::secondary(ui, "Cancel", true).clicked() {
                    cancel = true;
                }
            });
        });
        if cancel {
            self.pending_batch = None;
        }
        if run && let Some(batch) = self.pending_batch.take() {
            self.start_batch(ctx, batch);
        }
    }

    fn confirm_action(&mut self, ctx: &egui::Context) {
        let Some(pending) = &self.pending else { return };
        let package_name = pending.package.as_ref().map_or_else(
            || "all WinGet-managed apps".into(),
            |package| package.name.clone(),
        );
        let package_id = pending.package.as_ref().map(|package| package.id.as_str());
        let command = winget::command_args(pending.action, package_id)
            .map(|args| format!("winget.exe {}", args.join(" ")));
        let command_valid = command.is_ok();
        let action = pending.action;
        let mut run = false;
        let mut cancel = false;
        egui::Modal::new(egui::Id::NULL.with("winget-confirm")).show(ctx, |ui| {
            ui.set_width(480.0);
            ui.label(RichText::new(format!("{} {package_name}?", action.label())).font(FontId::new(theme::T_TITLE, semibold())).color(tokens(ctx).text));
            ui.add_space(theme::S2);
            let t = tokens(ctx);
            match action {
                Action::Install => ui.label(RichText::new("WinGet will install the exact catalog package. Its interactive installer may request administrator approval or a restart.").color(t.muted)),
                Action::Upgrade => ui.label(RichText::new("WinGet will attempt to upgrade this exact package. If no update applies, WinGet will report that in its console.").color(t.muted)),
                Action::Uninstall => ui.label(RichText::new("This removes the package through WinGet. The uninstaller may remove app data or require a restart.").color(t.warn)),
                Action::UpgradeAll => ui.label(RichText::new("WinGet will attempt to upgrade every package it can update. Individual installers may require administrator approval or a restart.").color(t.warn)),
            };
            ui.add_space(theme::S2);
            match command {
                Ok(command) => ui.label(RichText::new(command).monospace().size(theme::T_CAPTION).color(t.text)),
                Err(ref error) => ui.label(RichText::new(error).color(t.bad)),
            };
            ui.add_space(theme::S3);
            ui.horizontal(|ui| {
                if kit::primary(ui, "Open WinGet console", command_valid && self.operation_rx.is_none()).clicked() {
                    run = true;
                }
                if kit::secondary(ui, "Cancel", true).clicked() {
                    cancel = true;
                }
            });
        });
        if cancel {
            self.pending = None;
        }
        if run && let Some(pending) = self.pending.take() {
            self.start_operation(ctx, pending);
        }
    }
}
