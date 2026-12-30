//! egui window: layout, copy and the few widgets that need to talk to
//! the native file chooser.
//!
//! Every decision (verification, lookup fallback, queue and close flow) lives
//! in [`super::controller`]. This file only draws it and forwards clicks, so the
//! window stays responsive while the worker runs the engine.

use std::time::Duration;

use eframe::egui::{self, Align, Color32, Layout, RichText, Vec2};
use twitch_dlp_ui::{AudioPolicy, Downloader, JobId, JobState, LinkKind, Transfer};

use super::{
    controller::{App, CloseState, EngineStatus, Extent, LiveQualities, LookupState, Transport},
    service::{JobView, Service},
    settings::EngineSettings,
};

#[path = "glass.rs"]
mod glass;
use glass::{ACCENT, ALERT, DIM, OK, PURPLE, SELECTED, TEXT, frost, style};

/// Opens the desktop window. Returns when the window has been closed.
/// Linux Wayland asks EGL not to wait on surface presentation: some Mesa
/// drivers can otherwise block window events during a workspace switch.
/// TWITCH_DLP_UI_VSYNC=1 restores waiting; 0 opts into non-waiting.
fn wait_for_vsync(linux: bool, explicit: Option<&std::ffi::OsStr>, session: Option<&std::ffi::OsStr>, display: Option<&std::ffi::OsStr>) -> bool {
    if let Some(value) = explicit {
        if value == "0" { return false; }
        if !value.is_empty() { return true; }
    }
    if !linux { return true; }
    let wayland = display.is_some_and(|value| !value.is_empty())
        && session != Some(std::ffi::OsStr::new("x11"));
    !wayland
}

pub fn run(settings: EngineSettings) -> eframe::Result {
    let vsync = wait_for_vsync(
        cfg!(target_os = "linux"),
        std::env::var_os("TWITCH_DLP_UI_VSYNC").as_deref(),
        std::env::var_os("XDG_SESSION_TYPE").as_deref(),
        std::env::var_os("WAYLAND_DISPLAY").as_deref(),
    );
    let options = eframe::NativeOptions {
        persist_window: false,
        vsync,
        viewport: egui::ViewportBuilder::default()
            .with_title("TDLP")
            .with_transparent(true)
            .with_app_id("tdlp")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([960.0, 760.0]),
        ..Default::default()
    };
    eframe::run_native(
        "TDLP",
        options,
        Box::new(move |creation| {
            let context = creation.egui_ctx.clone();
            style(&context);
            let logo_image = image::load_from_memory(include_bytes!("../../docs/logo.png"))?;
            let mut logo_rgba = logo_image.to_rgba8();
            for pixel in logo_rgba.pixels_mut() {
                let [r, g, b, alpha] = pixel.0;
                if b > r.max(g).saturating_add(32) {
                    pixel.0 = [ACCENT.r(), ACCENT.g(), ACCENT.b(), alpha];
                }
            }
            let logo_size = [logo_rgba.width() as usize, logo_rgba.height() as usize];
            let logo = context.load_texture(
                "product-logo",
                egui::ColorImage::from_rgba_unmultiplied(logo_size, logo_rgba.as_raw()),
                egui::TextureOptions::LINEAR,
            );
            let engine = settings
                .engine()
                .unwrap_or_else(|| twitch_dlp_ui::Engine::new("twitch-dlp"));
            let repaint = context.clone();
            let service = Service::spawn(engine, move || repaint.request_repaint());
            Ok(Box::new(Window {
                app: App::new(service, settings).with_session(super::storage::directory()),
                page: Page::Download,
                settings_open: false,
                advanced_open: false,
                history_clear_open: false,
                logo,
                tool_task: None,
                tool_status: None,
            }))
        }),
    )
}

fn paint_navigation_icon(ui: &egui::Ui, rect: egui::Rect, icon: NavigationIcon, color: Color32) {
    let center = egui::pos2(rect.left() + 22.0, rect.center().y);
    let stroke = egui::Stroke::new(1.8_f32, color);
    let painter = ui.painter();
    match icon {
        NavigationIcon::Download => {
            painter.line_segment([center + egui::vec2(0.0, -7.0), center], stroke);
            painter.line_segment([center + egui::vec2(-4.0, -3.0), center], stroke);
            painter.line_segment([center + egui::vec2(4.0, -3.0), center], stroke);
            painter.line_segment(
                [
                    center + egui::vec2(-8.0, 5.0),
                    center + egui::vec2(-8.0, 9.0),
                ],
                stroke,
            );
            painter.line_segment(
                [center + egui::vec2(8.0, 5.0), center + egui::vec2(8.0, 9.0)],
                stroke,
            );
            painter.line_segment(
                [
                    center + egui::vec2(-8.0, 9.0),
                    center + egui::vec2(8.0, 9.0),
                ],
                stroke,
            );
        }
        NavigationIcon::Queue => {
            for offset in [-6.0, 0.0, 6.0] {
                let row = center.y + offset;
                painter.circle_filled(egui::pos2(center.x - 7.0, row), 1.4, color);
                painter.line_segment(
                    [
                        egui::pos2(center.x - 2.0, row),
                        egui::pos2(center.x + 7.0, row),
                    ],
                    stroke,
                );
            }
        }
        NavigationIcon::Settings => {
            painter.circle_stroke(center, 5.5, stroke);
            painter.circle_filled(center, 1.7, color);
            for (x, y) in [
                (0.0, -9.0),
                (0.0, 9.0),
                (-9.0, 0.0),
                (9.0, 0.0),
                (-6.5, -6.5),
                (6.5, -6.5),
                (-6.5, 6.5),
                (6.5, 6.5),
            ] {
                let direction = egui::vec2(x, y);
                painter.line_segment([center + direction * 0.72, center + direction], stroke);
            }
        }
    }
}

fn workflow_step(ui: &mut egui::Ui, number: u8, title: &str, detail: &str) {
    ui.horizontal(|ui| {
        let (marker, _) = ui.allocate_exact_size(Vec2::splat(28.0), egui::Sense::hover());
        ui.painter()
            .circle_stroke(marker.center(), 11.0, egui::Stroke::new(1.5_f32, ACCENT));
        ui.painter().text(
            marker.center(),
            egui::Align2::CENTER_CENTER,
            number.to_string(),
            egui::FontId::proportional(12.0),
            PURPLE,
        );
        ui.vertical(|ui| {
            ui.label(RichText::new(title).strong());
            preview_message(ui, detail);
        });
    });
}

fn summary_row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [82.0, ui.spacing().interact_size.y],
            egui::Label::new(RichText::new(label).small().color(DIM)),
        );
        ui.add(egui::Label::new(RichText::new(value).strong()).wrap());
    });
    ui.add_space(5.0);
}

fn preview_message(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).color(DIM)).wrap());
}

fn warning(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.add(egui::Label::new(RichText::new(text.into()).color(ALERT)).wrap());
}

fn accent_button(ui: &mut egui::Ui, label: &str, width: f32, enabled: bool) -> egui::Response {
    let response = ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).strong().color(if enabled {
            Color32::WHITE
        } else {
            DIM
        }))
        .min_size(Vec2::new(width, 40.0))
        .fill(if enabled { PURPLE } else { Color32::WHITE }),
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect.expand(3.0),
            6.0,
            egui::Stroke::new(2.0_f32, ACCENT),
            egui::StrokeKind::Outside,
        );
    }
    response
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum Page {
    #[default]
    Download,
    Queue,
}

enum ToolOutcome {
    LocalEngine(std::path::PathBuf),
    Packages(String),
}

pub(crate) struct Window<T: Transport> {
    app: App<T>,
    page: Page,
    settings_open: bool,
    advanced_open: bool,
    history_clear_open: bool,
    logo: egui::TextureHandle,
    tool_task: Option<std::sync::mpsc::Receiver<Result<ToolOutcome, String>>>,
    tool_status: Option<(String, bool)>,
}

#[derive(Clone, Copy)]
enum Action {
    TogglePause(JobId),
    Cancel(JobId),
    Retry(JobId),
    Repair(JobId),
    Discard(JobId),
}

#[derive(Clone, Copy)]
enum NavigationIcon {
    Download,
    Queue,
    Settings,
}

impl eframe::App for Window<Service> {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        // A close from the window manager or the title bar is only a request:
        // the active download has to stop before the window really closes.
        if context.input(|input| input.viewport().close_requested())
            && self.app.close != CloseState::Closed
        {
            // Until the worker has stopped the engine, the window stays open.
            context.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.app.request_close();
        }
        self.app.poll();
        self.poll_tool_task(context);
        self.paint(context);
        if self.app.take_exit() {
            context.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if self.app.is_closing() {
            context.request_repaint();
        } else if self.app.active.is_some() || self.busy_lookup() {
            context.request_repaint_after(Duration::from_millis(120));
        }
    }
}

#[cfg(test)]
#[allow(
    dead_code,
    reason = "used by the headless integration tests, not the binary test target"
)]
impl<T: Transport> Window<T> {
    pub(crate) fn headless(context: &egui::Context, app: App<T>) -> Self {
        style(context);
        Self {
            app,
            page: Page::Download,
            settings_open: false,
            advanced_open: false,
            history_clear_open: false,
            logo: context.load_texture(
                "test-logo",
                egui::ColorImage::filled([1, 1], Color32::WHITE),
                egui::TextureOptions::LINEAR,
            ),
            tool_task: None,
            tool_status: None,
        }
    }

    pub(crate) fn controller(&mut self) -> &mut App<T> {
        &mut self.app
    }

    pub(crate) fn frame(&mut self, context: &egui::Context) {
        self.app.poll();
        self.poll_tool_task(context);
        self.paint(context);
    }
}

impl<T: Transport> Window<T> {
    fn poll_tool_task(&mut self, context: &egui::Context) {
        let result = if let Some(receiver) = &self.tool_task {
            match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    context.request_repaint_after(Duration::from_millis(200));
                    None
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err("Dependency installer ended unexpectedly.".into())),
            }
        } else { None };
        let Some(result) = result else { return; };
        self.tool_task = None;
        match result {
            Ok(ToolOutcome::LocalEngine(path)) => {
                self.tool_status = Some((format!("Installed twitch-dlp at {}. Verifying it now.", path.display()), true));
                self.app.apply_local_engine(path);
            }
            Ok(ToolOutcome::Packages(message)) => {
                self.tool_status = Some((message, true));
                self.app.refresh_dependencies();
                self.app.verify_engine();
            }
            Err(error) => {
                self.tool_status = Some((error, false));
                self.app.refresh_dependencies();
            }
        }
        context.request_repaint();
    }

    fn start_local_tool_install(&mut self) {
        let Some(root) = super::dependencies::app_data_root() else {
            self.tool_status = Some(("No writable app data directory is configured.".into(), false));
            return;
        };
        let Some(npm) = self.app.dependencies.npm.clone() else {
            self.tool_status = Some(("npm is required to install the isolated twitch-dlp.".into(), false));
            return;
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        self.tool_task = Some(receiver);
        self.tool_status = None;
        std::thread::spawn(move || {
            let result = super::dependencies::install_local_twitch_dlp(&npm, &root).map(ToolOutcome::LocalEngine);
            let _ = sender.send(result);
        });
    }

    fn start_packages_install(&mut self, packages: Vec<&'static str>) {
        let command = match super::dependencies::system_install_command(&packages, self.app.dependencies.arch_like) {
            Ok(command) => command,
            Err(error) => { self.tool_status = Some((error, false)); return; }
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        self.tool_task = Some(receiver);
        self.tool_status = None;
        std::thread::spawn(move || {
            let result = super::dependencies::install_packages(&command).map(ToolOutcome::Packages);
            let _ = sender.send(result);
        });
    }

    fn busy_lookup(&self) -> bool {
        matches!(self.app.lookup, LookupState::Loading)
    }

    fn brand(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.image((self.logo.id(), Vec2::splat(44.0)));
            ui.vertical(|ui| {
                ui.label(RichText::new("TDLP").size(20.0).strong());
                ui.label(RichText::new("Twitch downloads").size(12.0).color(DIM));
            });
        });
    }

    fn navigation(&mut self, ui: &mut egui::Ui, rail: bool) {
        let queue = if self.app.jobs.is_empty() {
            "Queue".to_owned()
        } else {
            format!("Queue ({})", self.app.jobs.len())
        };
        // Let the rail show through at rest; retain hover and focus strokes.
        let idle = &mut ui.visuals_mut().widgets.inactive;
        idle.weak_bg_fill = Color32::TRANSPARENT;
        idle.bg_stroke = egui::Stroke::NONE;
        let size = egui::vec2(if rail { ui.available_width() } else { 0.0 }, 44.0);
        for (page, label, icon) in [
            (Page::Download, "New Download", NavigationIcon::Download),
            (Page::Queue, &queue, NavigationIcon::Queue),
        ] {
            let active = self.page == page && !self.settings_open;
            let mut button = egui::Button::new(RichText::new(label).strong().color(if active {
                TEXT
            } else {
                DIM
            }))
            .min_size(size)
            .selected(active);
            if active {
                button = button.fill(SELECTED);
            }
            let response = ui.add(button);
            if rail {
                paint_navigation_icon(ui, response.rect, icon, if active { ACCENT } else { DIM });
            }
            if response.clicked() {
                self.page = page;
            }
        }
        let mut settings = egui::Button::new(
            RichText::new("Settings")
                .strong()
                .color(if self.settings_open { TEXT } else { DIM }),
        )
        .min_size(size)
        .selected(self.settings_open);
        if self.settings_open {
            settings = settings.fill(SELECTED);
        }
        let response = ui.add(settings);
        if rail {
            paint_navigation_icon(
                ui,
                response.rect,
                NavigationIcon::Settings,
                if self.settings_open { ACCENT } else { DIM },
            );
        }
        if response.clicked() {
            self.app.refresh_dependencies();
            self.settings_open = true;
        }
    }

    fn paint(&mut self, context: &egui::Context) {
        let width = context.available_rect().width();
        let rail = width >= 860.0;
        context.layer_painter(egui::LayerId::background()).rect_filled(
            context.available_rect(),
            0,
            Color32::from_white_alpha(199),
        );
        let chrome = frost(egui::Frame::side_top_panel(&context.style()))
            .inner_margin(egui::Margin::same(18));
        if rail {
            egui::SidePanel::left("navigation")
                .resizable(false)
                .exact_width(if width >= 1080.0 { 232.0 } else { 208.0 })
                .frame(chrome)
                .show(context, |ui| {
                    self.brand(ui);
                    ui.add_space(24.0);
                    ui.spacing_mut().item_spacing.y = 8.0;
                    ui.with_layout(Layout::top_down(Align::Center), |ui| {
                        self.navigation(ui, true);
                    });
                    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                        let (text, color) = engine_badge(&self.app.engine);
                        ui.add(egui::Label::new(RichText::new(text).small().color(color)).wrap());
                    });
                });
        } else {
            egui::TopBottomPanel::top("compact-navigation")
                .frame(chrome)
                .show(context, |ui| {
                    ui.horizontal(|ui| {
                        self.brand(ui);
                    });
                    ui.horizontal_wrapped(|ui| self.navigation(ui, false));
                });
        }
        let margin = if width >= 1120.0 { 32 } else { 20 };
        egui::CentralPanel::default()
            .frame(
                egui::Frame::central_panel(&context.style())
                    .inner_margin(egui::Margin::same(margin)),
            )
            .show(context, |ui| {
                let viewport_width = ui.available_width();
                match self.page {
                    Page::Download => {
                        egui::ScrollArea::vertical()
                            .id_salt("download")
                            .auto_shrink([false, false])
                            .show(ui, |ui| self.download_page(ui, viewport_width));
                    }
                    Page::Queue => {
                        egui::ScrollArea::vertical()
                            .id_salt("queue")
                            .auto_shrink([false, false])
                            .show(ui, |ui| self.queue(ui));
                    }
                }
            });
        self.settings_modal(context);
        self.close_modal(context);
    }

    fn download_page(&mut self, ui: &mut egui::Ui, viewport_width: f32) {
        ui.set_max_width(viewport_width.min(1320.0));
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.spacing_mut().interact_size.y = 36.0;
        ui.heading(RichText::new("New Download").size(32.0).strong());
        let active = self
            .app
            .active
            .and_then(|id| self.app.jobs.iter().find(|job| job.id == id).cloned());
        if viewport_width >= 640.0 {
            ui.spacing_mut().item_spacing.x = 16.0;
            ui.columns(2, |columns| {
                columns[0].spacing_mut().item_spacing.x = 10.0;
                columns[0].spacing_mut().item_spacing.y = 5.0;
                self.download_draft(&mut columns[0]);
                self.details_panel(&mut columns[1], active.is_some());
            });
        } else {
            self.download_draft(ui);
        }
        if let Some(job) = &active {
            if !matches!(self.app.lookup, LookupState::Ready) && !self.app.best_available() {
                ui.add_space(16.0);
                ui.separator();
                ui.add_space(12.0);
            }
            self.active_download(ui, job);
        }
    }

    fn download_draft(&mut self, ui: &mut egui::Ui) {
        // Keep the form's widget IDs stable when the active card comes and goes.
        ui.scope_builder(egui::UiBuilder::new().id("download-draft"), |ui| {
            frost(egui::Frame::group(ui.style()))
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    self.prepare(ui);
                });
        });
    }

    fn details_panel(&self, ui: &mut egui::Ui, active: bool) {
        frost(egui::Frame::group(ui.style()))
            .inner_margin(egui::Margin::same(16))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.heading(RichText::new("Download Details").size(20.0).strong());
                ui.add_space(12.0);
                if self.app.recording_now() {
                    ui.heading("Live recording");
                    self.metadata_rows(ui);
                    summary_row(ui, "Engine", "Streamlink");
                    summary_row(ui, "Stream", self.app.live_quality().unwrap_or("Best available quality"));
                    preview_message(ui, "Recording starts when the queue reaches this job, not when you add it.");
                    return;
                }
                if self.app.best_available() || matches!(self.app.lookup, LookupState::Ready) {
                    self.link_details(ui);
                    return;
                }
                if active && matches!(self.app.lookup, LookupState::Idle) {
                    ui.label(
                        RichText::new("Prepare another download")
                            .size(22.0)
                            .strong(),
                    );
                    preview_message(
                        ui,
                        "The active job stays visible below while you set up the next link.",
                    );
                    return;
                }
                match &self.app.lookup {
                    LookupState::Idle => self.workflow_overview(ui),
                    LookupState::Loading => {
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new().size(18.0).color(ACCENT));
                            ui.label(RichText::new("Checking available formats…").strong());
                        });
                        preview_message(
                            ui,
                            "TDLP is asking the configured engine for this link’s formats.",
                        );
                    }
                    LookupState::ListingFailed(_) => {
                        ui.label(RichText::new("Quality lookup failed").strong());
                        preview_message(
                            ui,
                            "Retry the lookup or choose Best available in the form.",
                        );
                    }
                    LookupState::Unavailable(detail) => {
                        self.metadata_rows(ui);
                        warning(ui, "This media is unavailable.");
                        preview_message(ui, &display_detail(detail));
                    }
                    LookupState::EngineFailed(problem) | LookupState::LinkFailed(problem) => {
                        warning(ui, display_detail(&problem.detail));
                    }
                    LookupState::Ready => unreachable!(),
                }
            });
    }

    fn workflow_overview(&self, ui: &mut egui::Ui) {
        ui.label(RichText::new("From link to file").size(23.0).strong());
        ui.add_space(4.0);
        preview_message(
            ui,
            "Twitch VODs, clips, live channels and TwitchTracker links are supported.",
        );
        ui.add_space(14.0);
        workflow_step(
            ui,
            1,
            "Look up formats",
            "TDLP lists the qualities reported by twitch-dlp.",
        );
        ui.add_space(10.0);
        workflow_step(
            ui,
            2,
            "Choose what to save",
            "Pick a format and destination. VOD ranges are approximate.",
        );
        ui.add_space(10.0);
        workflow_step(
            ui,
            3,
            "Download your media",
            "It starts when possible; additional downloads wait automatically.",
        );
    }

    fn metadata_rows(&self, ui: &mut egui::Ui) {
        if let Some(metadata) = &self.app.metadata {
            ui.spacing_mut().interact_size.y = 20.0;
            ui.spacing_mut().item_spacing.y = 3.0;
            for (name, value) in [
                ("Title", metadata.title.as_deref()),
                ("Streamer", metadata.streamer.as_deref()),
                ("Date", metadata.date.as_deref()),
            ] {
                if let Some(text) = value.map(str::trim).filter(|s| !s.is_empty()) {
                    summary_row(ui, name, text);
                }
            }
            if let Some(duration) = metadata.duration.filter(|&s| s > 0) {
                summary_row(ui, "Duration", &clock(duration));
            }
        }
    }

    fn link_details(&self, ui: &mut egui::Ui) {
        let Some(link) = self.app.link() else {
            self.workflow_overview(ui);
            return;
        };
        let media_type = match link.kind() {
            LinkKind::Vod if link.is_live() => "Live VOD",
            LinkKind::Vod => "Twitch VOD",
            LinkKind::Clip => "Twitch Clip",
        };
        ui.label(RichText::new(media_type).size(24.0).strong());
        ui.add_space(4.0);
        self.metadata_rows(ui);
        summary_row(ui, "Media ID", tail(link.as_str()));
        let source = url::Url::parse(link.as_str())
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or_else(|| "Twitch".to_owned());
        summary_row(ui, "Source", &source);
        ui.separator();
        let quality = if self.app.best_available() {
            "Best available".to_owned()
        } else {
            self.app
                .selected_format()
                .map(|id| format_label(id, &self.app.formats))
                .unwrap_or_else(|| "Engine default".to_owned())
        };
        summary_row(ui, "Quality", &quality);
        let content = match (link.kind(), self.app.extent()) {
            (LinkKind::Clip, _) => "Full clip".to_owned(),
            (LinkKind::Vod, Extent::Full) => "Full VOD".to_owned(),
            (LinkKind::Vod, Extent::Minutes) => {
                let start = self.app.start.trim();
                let start = if start.is_empty() { "00:00" } else { start };
                format!("{} min from {start} (approx.)", self.app.minutes)
            }
            (LinkKind::Vod, Extent::ToEnd) => "To end (approx.)".to_owned(),
            (LinkKind::Vod, Extent::Range) => {
                if self.app.start.is_empty() && self.app.end.is_empty() {
                    "Approximate VOD range".to_owned()
                } else {
                    format!("{}–{} (approx.)", self.app.start, self.app.end)
                }
            }
        };
        summary_row(ui, "Content", &content);
        ui.add_space(12.0);
        preview_message(
            ui,
            "Details stay limited to what the link and engine actually report.",
        );
    }

    fn active_download(&mut self, ui: &mut egui::Ui, job: &JobView) {
        ui.spacing_mut().interact_size.y = 22.0;
        ui.horizontal_wrapped(|ui| {
            ui.heading("Active download");
            transfer_label(ui, job, self.app.transfer);
        });
        let mut action = None;
        let stopping = matches!(job.state, JobState::Cancelled);
        frost(egui::Frame::group(ui.style()))
            .inner_margin(egui::Margin::symmetric(14, 8))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(label_of(job)).size(16.0).strong());
                        preview_message(ui, &meta(job));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        process_actions(ui, job, &mut action);
                        let (status, color) = if stopping {
                            ("Stopping", DIM)
                        } else {
                            (state_label(&job.state), state_color(&job.state))
                        };
                        ui.label(RichText::new(status).strong().color(color));
                    });
                });
                match job.progress.percent() {
                    Some(percent) => {
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::ProgressBar::new(f32::from(percent) / 100.0)
                                    .desired_width((ui.available_width() - 58.0).max(80.0))
                                    .desired_height(7.0)
                                    .fill(ACCENT),
                            );
                            ui.label(RichText::new(format!("{percent}%")).strong());
                        });
                    }
                    None if matches!(job.state, JobState::Paused) => {}
                    None => {
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new().size(14.0).color(ACCENT));
                            ui.label("Progress unavailable");
                        });
                    }
                }
            });
        self.apply_action(action);
    }

    fn prepare(&mut self, ui: &mut egui::Ui) {
        let label = ui.label(RichText::new("Twitch link").strong());
        self.link_row(ui, label.id);
        if self.app.link().is_some_and(|link| link.is_live()) {
            let mut live_now = self.app.recording_now();
            ui.horizontal(|ui| {
                ui.radio_value(&mut live_now, false, "From start");
                ui.radio_value(&mut live_now, true, "Record now");
            });
            self.app.set_live_now(live_now);
            if self.app.recording_now() {
                ui.columns(2, |columns| {
                    if draft_field(&mut columns[0], "Duration (min)", &mut self.app.live_minutes, "1–5999") {
                        self.app.notice = None;
                    }
                    self.live_quality_combo(&mut columns[1]);
                });
                match self.app.live_qualities() {
                    LiveQualities::Loading => {
                        ui.label("Checking Streamlink qualities…");
                    }
                    LiveQualities::Failed(problem) => {
                        preview_message(ui, &format!("{} You can still queue Best.", problem.detail));
                    }
                    _ => {}
                }
                if draft_field(ui, "Wait if offline (min)", &mut self.app.live_wait_minutes, "0 = don’t wait") {
                    self.app.notice = None;
                }
                if let Some(problem) = self.app.channel_wait_problem() { warning(ui, problem); }
                self.filename_row(ui);
                self.destination_row(ui);
                self.draft_footer(ui, LinkKind::Vod);
                return;
            }
            if draft_field(ui, "Wait if offline (min)", &mut self.app.live_wait_minutes, "0 = don’t wait") {
                self.app.notice = None;
            }
            if let Some(problem) = self.app.channel_wait_problem() { warning(ui, problem); }
        }
        self.lookup_status(ui);
        if matches!(self.app.lookup, LookupState::Ready) || self.app.best_available() || self.app.waits_for_channel() {
            self.draft(ui);
        }
    }

    fn lookup_link(&mut self) {
        if self.app.link().is_none() {
            self.app.notice = None;
        }
        self.app.lookup();
    }

    fn link_row(&mut self, ui: &mut egui::Ui, label: egui::Id) {
        let mut text = self.app.link_text.clone();
        let enabled = self.app.can_lookup() && !self.busy_lookup();
        let ready = matches!(self.app.lookup, LookupState::Ready);
        let asked = ui
            .horizontal(|ui| {
                let width = ui.available_width() - 96.0 - ui.spacing().item_spacing.x;
                let edit = ui
                    .add_sized(
                        [width, 40.0],
                        single_line(&mut text)
                            .hint_text("https://www.twitch.tv/videos/…")
                            .desired_width(f32::INFINITY),
                    )
                    .labelled_by(label);
                let edit_id = edit.id;
                edit.context_menu(|ui| {
                    if ui.button("Paste").clicked() {
                        ui.close();
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                        ui.ctx().memory_mut(|memory| memory.request_focus(edit_id));
                    }
                });
                if matches!(self.app.lookup, LookupState::LinkFailed(_)) {
                    ui.painter().rect_stroke(
                        edit.rect,
                        5.0,
                        egui::Stroke::new(1.0_f32, ALERT),
                        egui::StrokeKind::Inside,
                    );
                }
                let entered =
                    edit.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                let button = if ready {
                    ui.add_enabled(
                        enabled,
                        egui::Button::new("Look Up").min_size(egui::vec2(96.0, 40.0)),
                    )
                } else {
                    accent_button(ui, "Look Up", 96.0, enabled)
                };
                button.clicked() || (entered && enabled)
            })
            .inner;
        if text != self.app.link_text {
            self.app.edit_link(&text);
            self.app.notice = None;
        }
        if asked {
            self.lookup_link();
        }
    }

    fn lookup_status(&mut self, ui: &mut egui::Ui) {
        match &self.app.lookup {
            LookupState::Idle => match &self.app.engine {
                EngineStatus::Verifying => {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(14.0));
                        ui.label("Checking twitch-dlp…");
                    });
                }
                EngineStatus::Failed(problem) => {
                    if self.app.recovery_blocked {
                        warning(ui, "No installed Node version could start twitch-dlp.");
                        if ui.link("Open Settings").clicked() {
                            self.settings_open = true;
                        }
                    } else {
                        warning(
                            ui,
                            format!(
                                "Check the download engine in Settings: {}",
                                display_detail(&problem.detail)
                            ),
                        );
                    }
                }
                EngineStatus::Ready { .. } => {
                    preview_message(
                        ui,
                        "Paste a VOD, clip, live channel (twitch.tv/channel) or TwitchTracker link.",
                    );
                    if self.app.ffmpeg_problem.is_some() {
                        warning(
                            ui,
                            "FFmpeg is required for VOD downloads. Clips are still available.",
                        );
                    }
                }
            },
            LookupState::Loading => {
                ui.horizontal(|ui| {
                    ui.image((self.logo.id(), Vec2::splat(24.0)));
                    ui.add(egui::Spinner::new().size(14.0));
                    ui.label("Checking available qualities…");
                });
            }
            LookupState::Ready => {}
            LookupState::ListingFailed(problem) => {
                if !self.app.best_available() {
                    warning(
                        ui,
                        format!(
                            "Could not list qualities: {}",
                            display_detail(&problem.detail)
                        ),
                    );
                    preview_message(ui, "Try again or let twitch-dlp choose the quality.");
                    let (retry, automatic) = ui
                        .horizontal_wrapped(|ui| {
                            (
                                ui.button("Retry").clicked(),
                                ui.button("Best available").clicked(),
                            )
                        })
                        .inner;
                    if retry {
                        self.lookup_link();
                    }
                    if automatic {
                        self.app.choose_best_available();
                    }
                }
            }
            LookupState::Unavailable(detail) => warning(ui, display_detail(detail)),
            LookupState::EngineFailed(problem) => {
                warning(
                    ui,
                    format!(
                        "Lookup failed. Check the engine in Settings: {}",
                        display_detail(&problem.detail)
                    ),
                );
            }
            LookupState::LinkFailed(problem) => warning(ui, display_detail(&problem.detail)),
        }
    }

    fn draft(&mut self, ui: &mut egui::Ui) {
        let Some(link) = self.app.link() else {
            return;
        };
        let kind = link.kind();
        let live = link.is_live();
        ui.separator();
        ui.columns(2, |columns| {
            let label = columns[0].label(RichText::new("Quality").strong());
            if self.app.best_available() {
                preview_message(&mut columns[0], "Best available (chosen by twitch-dlp)");
            } else {
                self.format_combo(&mut columns[0], label.id);
            }
            if draft_field(&mut columns[1], "Rate limit (KiB/s)", &mut self.app.rate_limit, "Unlimited") {
                self.app.notice = None;
            }
        });
        if kind == LinkKind::Clip {
            ui.columns(2, |columns| {
                columns[0].strong("Content");
                preview_message(&mut columns[0], "Full clip");
                option_combo(&mut columns[1], "Downloader", &mut self.app.downloader, DOWNLOADERS);
            });
        } else {
            ui.horizontal(|ui| {
                ui.spacing_mut().interact_size.y = 18.0;
                ui.label(RichText::new(if live { "Live VOD" } else { "Content" }).strong());
                if ui.link("Advanced options").clicked() {
                    self.advanced_open = !self.advanced_open;
                }
            });
            if self.advanced_open {
                ui.columns(2, |columns| {
                    option_combo(&mut columns[0], "Downloader", &mut self.app.downloader, DOWNLOADERS);
                    option_combo(&mut columns[1], "Audio policy", &mut self.app.audio_policy, AUDIO_POLICIES);
                });
                ui.checkbox(&mut self.app.keep_fragments, "Keep fragments");
            }
            let mut extent = self.app.extent();
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.radio_value(&mut extent, Extent::Full, "Full VOD");
                ui.radio_value(&mut extent, Extent::Range, "Trim");
                ui.radio_value(&mut extent, Extent::Minutes, "Minutes");
                ui.radio_value(&mut extent, Extent::ToEnd, "To end");
            });
            if extent != self.app.extent() {
                self.app.set_extent(extent);
            }
            if extent != Extent::Full {
                self.range_fields(ui, extent);
                let message = if live && extent != Extent::ToEnd {
                    "Approximate cuts of available video only. This won’t record future footage."
                } else {
                    "Approximate cuts at video segment boundaries."
                };
                preview_message(ui, message);
            }
        }
        self.filename_row(ui);
        self.destination_row(ui);
        self.draft_footer(ui, kind);
    }

    fn filename_row(&mut self, ui: &mut egui::Ui) {
        let preview = self.app.filename_preview();
        ui.horizontal(|ui| {
            let label = ui.label("Filename");
            if ui.add(single_line(&mut self.app.name_template).hint_text("{title} [{id}]").desired_width(180.0)).labelled_by(label.id).changed() {
                self.app.notice = None;
            }
            match preview {
                Ok(name) => ui.add(egui::Label::new(RichText::new(format!("{name}.mp4")).small().color(DIM)).truncate()),
                Err(problem) => ui.add(egui::Label::new(RichText::new(problem).small().color(ALERT)).truncate()),
            };
        });
    }

    fn draft_footer(&mut self, ui: &mut egui::Ui, kind: LinkKind) {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let (engine, color) = match &self.app.engine {
                EngineStatus::Verifying => ("Checking engine", DIM),
                EngineStatus::Ready { .. } => ("Engine verified", OK),
                EngineStatus::Failed(_) => ("Engine unavailable", ALERT),
            };
            ui.label(RichText::new(engine).small().color(color));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if accent_button(ui, "Download", 112.0, self.app.can_enqueue()).clicked() {
                    self.app.enqueue();
                }
            });
        });
        if kind == LinkKind::Vod && !self.app.recording_now() && let Some(problem) = &self.app.section_problem {
            if self.app.extent() == Extent::Range {
                // A parsed but out-of-bounds interval already has a warning at the rail.
                if twitch_dlp_ui::Section::parse(&self.app.start, &self.app.end).is_err() {
                    warning(ui, "Enter an end time after the start. Use HH:MM:SS.");
                }
            } else {
                warning(ui, problem);
            }
        }
        if let Some(notice) = &self.app.notice {
            if notice == "Download added to the queue." {
                preview_message(ui, "Download added.");
            } else {
                warning(ui, display_detail(notice));
            }
        } else if kind == LinkKind::Vod && !self.app.recording_now() && self.app.ffmpeg_problem.is_some() {
            warning(ui, "FFmpeg is required to download VODs. See Settings.");
        } else if self.app.destination.trim().is_empty() {
            preview_message(ui, "Choose a destination folder to download.");
        }
    }

    fn live_quality_combo(&mut self, ui: &mut egui::Ui) {
        let label = ui.label(RichText::new("Quality").strong());
        let current = self.app.live_quality();
        let mut chosen = None;
        egui::ComboBox::from_id_salt("live_quality")
            .width(ui.available_width())
            .truncate()
            .selected_text(current.unwrap_or("Best"))
            .show_ui(ui, |ui| {
                if ui.selectable_label(current.is_none(), "Best").clicked() {
                    chosen = Some(None);
                }
                if let LiveQualities::Ready(names) = self.app.live_qualities() {
                    for name in names {
                        if ui.selectable_label(current == Some(name), name).clicked() {
                            chosen = Some(Some(name.clone()));
                        }
                    }
                }
            })
            .response
            .labelled_by(label.id);
        if let Some(name) = chosen {
            self.app.select_live_quality(name.as_deref());
        }
    }

    fn format_combo(&mut self, ui: &mut egui::Ui, label: egui::Id) {
        let selected = self
            .app
            .selected_format()
            .map(|id| format_label(id, &self.app.formats))
            .unwrap_or_else(|| "Choose a quality".to_owned());
        let mut chosen = None;
        egui::ComboBox::from_id_salt("quality")
            .width(ui.available_width())
            .truncate()
            .selected_text(selected)
            .show_ui(ui, |ui| {
                for format in &self.app.formats {
                    let label = format_label(&format.id, &self.app.formats);
                    let current = self.app.selected_format() == Some(format.id.as_str());
                    if ui.selectable_label(current, label).clicked() {
                        chosen = Some(format.id.clone());
                    }
                }
            })
            .response
            .labelled_by(label);
        if let Some(id) = chosen {
            self.app.select_format(Some(&id));
        }
    }

    fn range_fields(&mut self, ui: &mut egui::Ui, extent: Extent) {
        let mut start = self.app.start.clone();
        let mut end = self.app.end.clone();
        let mut minutes = self.app.minutes.clone();
        if extent == Extent::Range
            && let Some(duration) = self.app.metadata.as_ref().and_then(|m| m.duration)
            && duration > 0
        {
            // Keep incomplete edits intact. The rail follows valid manual bounds;
            // only explicit interaction replaces a partially typed range.
            let (mut from, mut to) = twitch_dlp_ui::Section::parse(&start, &end)
                .map(|s| (s.start_seconds(), s.end_seconds()))
                .unwrap_or((0, duration));
            if to > duration && !self.app.link().is_some_and(|link| link.is_live()) {
                warning(ui, format!("Choose a range within the VOD duration ({}).", clock(duration)));
            } else {
                from = from.min(duration - 1);
                to = to.min(duration);
                if super::timeline::timeline(ui, duration, &mut from, &mut to)
                    || (start.is_empty() && end.is_empty())
                {
                    start = clock(from);
                    end = clock(to);
                }
            }
        }
        ui.columns(2, |columns| match extent {
            Extent::Range => {
                draft_field(&mut columns[0], "Start", &mut start, "HH:MM:SS");
                draft_field(&mut columns[1], "End", &mut end, "HH:MM:SS");
            }
            Extent::Minutes => {
                draft_field(&mut columns[0], "Start (min or time)", &mut start, "00:00:00");
                draft_field(&mut columns[1], "Duration (min)", &mut minutes, "e.g. 10");
            }
            Extent::ToEnd => {
                draft_field(&mut columns[0], "Start (HH:MM:SS)", &mut start, "00:00:00");
            }
            Extent::Full => unreachable!(),
        });
        if extent == Extent::Minutes {
            ui.horizontal_wrapped(|ui| {
                for preset in [5, 15, 30] {
                    ui.selectable_value(&mut minutes, preset.to_string(), format!("{preset} min"));
                }
            });
        }
        if start != self.app.start || end != self.app.end || minutes != self.app.minutes {
            self.app.set_range(&start, &end);
            self.app.minutes = minutes;
        }
    }

    fn destination_row(&mut self, ui: &mut egui::Ui) {
        let mut destination = self.app.destination.clone();
        let label = ui.label(RichText::new("Destination folder").strong());
        let browse = ui
            .horizontal(|ui| {
                let width = ui.available_width() - 90.0 - ui.spacing().item_spacing.x;
                ui.add_sized(
                    [width, 40.0],
                    single_line(&mut destination).desired_width(f32::INFINITY),
                )
                .labelled_by(label.id);
                ui.add(egui::Button::new("Browse…").min_size(egui::vec2(90.0, 40.0)))
                    .clicked()
            })
            .inner;
        if browse && let Some(folder) = rfd::FileDialog::new().pick_folder() {
            destination = folder.display().to_string();
        }
        if destination != self.app.destination {
            self.app.set_destination(&destination);
        }
    }

    fn saved_downloads(&mut self, ui: &mut egui::Ui) {
        let mut restore = None;
        let mut error = None;
        let mut history_clear = self.history_clear_open;
        for (state, title) in [("Pending", "Previous session"), ("Finished", "History")] {
            if !self.app.saved.records.iter().any(|r| r.state == state) {
                continue;
            }
            let id = ui.make_persistent_id(("saved-downloads", state));
            let header = egui::collapsing_header::CollapsingState::load_with_default_open(
                ui.ctx(), id, state == "Pending")
                .show_header(ui, |ui| {
                    ui.label(title);
                    if state == "Finished" && ui.small_button("Clear").clicked() {
                        history_clear = !history_clear;
                        self.history_clear_open = history_clear;
                    }
                });
            header.body(|ui| {
                if state == "Pending" {
                    preview_message(ui, "Resume continues verified VOD fragments. Restart starts fresh; live channels use the current broadcast.");
                }
                for (index, job) in self.app.saved.records.iter().enumerate().rev().filter(|(_,r)|r.state == state) {
                    ui.push_id(index, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            if state == "Pending" {
                                if ui.add_enabled(self.app.can_lookup(), egui::Button::new(if job.can_resume() { "Resume" } else { "Restart" })).clicked() {
                                    restore=Some(index);
                                }
                            } else if ui.button("Open video").clicked() && let Err(e)=job.open_video() {
                                error=Some(format!("Could not open video: {e}"));
                            }
                            ui.label(job.file.as_deref().or(job.stem.as_deref()).unwrap_or(&job.link));
                            ui.label(RichText::new(saved_meta(job)).small().color(DIM));
                        });
                    });
                }
            });
        }
        if self.app.saved.records.iter().all(|r| r.state != "Finished") {
            self.history_clear_open = false;
        }
        if self.history_clear_open {
            let response = egui::Modal::new(egui::Id::new("clear-history")).show(ui.ctx(), |ui| {
                ui.heading("Clear history?");
                ui.label("Completed entries will be removed. Video files stay on disk; current and pending downloads are kept.");
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        self.history_clear_open = false;
                    }
                    if ui.add_enabled(self.app.can_clear_history(), egui::Button::new("Clear history")).clicked() {
                        self.app.clear_history();
                        if self.app.saved.records.iter().all(|r| r.state != "Finished") {
                            self.history_clear_open = false;
                        }
                    }
                });
            });
            if response.should_close() {
                self.history_clear_open = false;
            }
        }
        if error.is_some() {
            self.app.notice = error;
        }
        if let Some(index) = restore {
            self.app.restore_job(index);
        }
    }

    fn queue(&mut self, ui: &mut egui::Ui) {
        let jobs = self.app.jobs.clone();
        let active = self.app.active;
        let waiting = jobs
            .iter()
            .filter(|job| matches!(job.state, JobState::Queued))
            .count();
        let mut action = None;
        ui.set_max_width(1040.0);
        ui.heading(RichText::new("Queue").size(32.0).strong());
        if let Some(notice) = &self.app.notice
            && notice != "Download added to the queue."
        {
            warning(ui, display_detail(notice));
        }
        self.saved_downloads(ui);
        if jobs.is_empty() && !self.app.saved.records.is_empty() {
            return;
        }
        if jobs.is_empty() {
            preview_message(ui, "Nothing in the queue yet. Start from New Download.");
            return;
        }
        ui.label(RichText::new(format!("{waiting} waiting")).color(DIM));
        if self.app.can_clear_terminal_jobs() {
            if ui
                .button("Clear finished, failed, and cancelled entries")
                .clicked()
            {
                self.app.clear_terminal_jobs();
            }
            preview_message(
                ui,
                "Also clears entries with discarded partials. Retry and Resume actions are removed. No files are deleted.",
            );
        }
        for job in &jobs {
            if Some(job.id) != active && matches!(job.state, JobState::Queued) {
                continue;
            }
            let transfer = (Some(job.id) == active).then_some(self.app.transfer);
            job_card(ui, job, transfer, &mut action);
        }
        let pending: Vec<&JobView> = jobs
            .iter()
            .filter(|job| Some(job.id) != active && matches!(job.state, JobState::Queued))
            .collect();
        if !pending.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new("Waiting").small().color(DIM));
            for job in pending {
                frost(egui::Frame::group(ui.style())).show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.add(egui::Label::new(RichText::new(label_of(job)).strong()).wrap());
                        if job.retrying {
                            ui.label(RichText::new("Waiting for channel").color(PURPLE));
                        }
                    });
                    preview_message(ui, &meta(job));
                    if ui.button("Remove").clicked() {
                        action = Some(Action::Cancel(job.id));
                    }
                });
            }
        }
        self.apply_action(action);
    }

    fn apply_action(&mut self, action: Option<Action>) {
        match action {
            Some(Action::TogglePause(id)) => self.app.toggle_pause(id),
            Some(Action::Cancel(id)) => {
                self.app.cancel_job(id);
            }
            Some(Action::Retry(id)) => {
                self.app.retry_job(id);
            }
            Some(Action::Repair(id)) => {
                self.app.repair_job(id);
            }
            Some(Action::Discard(id)) => {
                self.app.discard_job(id);
            }
            None => {}
        }
    }

    fn settings_modal(&mut self, context: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let mut verify = false;
        let mut close = false;
        let mut install_local = false;
        let mut install_packages: Option<Vec<&'static str>> = None;
        let response = egui::Modal::new(egui::Id::new("engine-settings")).show(context, |ui| {
            ui.set_max_width(520.0);
            ui.heading("Settings");
            egui::ScrollArea::vertical().max_height(560.0).show(ui, |ui| {
            ui.label(RichText::new("Download engine").strong());
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "Verify the executable and its dependencies. The app does not install anything or change Node.",
                    )
                    .color(DIM),
                )
                .wrap(),
            );
            ui.add_space(8.0);
            if !self.app.saved.executable.is_empty()
                && ui.button("Load saved engine settings").clicked() {
                self.app.settings.executable.clone_from(&self.app.saved.executable);
                self.app.settings.node.clone_from(&self.app.saved.node);
            }
            let executable = ui.label(RichText::new("Executable path").strong());
            ui.add(
                single_line(&mut self.app.settings.executable)
                    .hint_text("twitch-dlp")
                    .desired_width(f32::INFINITY),
            ).labelled_by(executable.id);
            ui.add_space(6.0);
            let node = ui.label(
                RichText::new("Node version with mise (optional)")
                    .strong()
                    .color(TEXT),
            );
            ui.add(
                single_line(&mut self.app.settings.node)
                    .hint_text("e.g. 26.13.0")
                    .desired_width(f32::INFINITY),
            ).labelled_by(node.id);
            if let Some(problem) = self.app.settings.node_problem() {
                warning(ui, display_detail(&problem));
            }
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "Leave blank to use system Node. With a version, the app runs mise exec node@VERSION -- twitch-dlp.",
                    )
                    .small()
                    .color(DIM),
                )
                .wrap(),
            );
            ui.add_space(8.0);
            let (text, color) = engine_badge(&self.app.engine);
            ui.label(RichText::new(text).color(color));
            if let Some(node) = &self.app.recovered_node {
                ui.label(format!("Using Node {node} for this session."));
                ui.label(RichText::new("Verify engine uses the fields above.").small().color(DIM));
            }
            if let EngineStatus::Failed(problem) = &self.app.engine {
                warning(ui, display_detail(&problem.detail));
            }
            if let Some(problem) = &self.app.ffmpeg_problem {
                warning(ui, display_detail(problem));
            }
            ui.separator();
            ui.label(RichText::new("Chromium fallback").strong());
            ui.add(egui::Label::new(RichText::new(
                "Used by twitch-dlp when TwitchTracker needs a browser. Changes apply after Verify engine.",
            ).small().color(DIM)).wrap());
            ui.checkbox(&mut self.app.settings.browser.headless, "Run Chromium headless");
            ui.columns(2, |columns| {
                let exe = columns[0].label("Chromium executable (optional)");
                columns[0].add(single_line(&mut self.app.settings.browser.executable)
                    .hint_text("Automatic").desired_width(f32::INFINITY)).labelled_by(exe.id);
                let timeout = columns[1].label("Launch timeout (seconds)");
                columns[1].add(single_line(&mut self.app.settings.browser.timeout_seconds)
                    .desired_width(f32::INFINITY)).labelled_by(timeout.id);
            });
            let port = ui.label("DevTools port");
            ui.add(single_line(&mut self.app.settings.browser.port).desired_width(120.0)).labelled_by(port.id);
            if let Some(problem) = self.app.settings.browser.problem() { warning(ui, problem); }
            ui.separator();
            ui.label(RichText::new("Dependencies").strong());
            let deps = self.app.dependencies.clone();
            dependency_row(ui, "FFmpeg", deps.ffmpeg, "Required for VOD assembly");
            dependency_row(ui, "Streamlink", deps.streamlink, "Required for Record now");
            dependency_row(ui, "npm", deps.npm.is_some(), "Used to install isolated twitch-dlp");
            dependency_row(ui, "curl", deps.curl, "Optional downloader");
            dependency_row(ui, "aria2c", deps.aria2c, "Optional downloader");
            dependency_row(ui, "Chromium", deps.chromium, "Optional TwitchTracker fallback");
            let busy = self.tool_task.is_some();
            if let Some(path) = &deps.local_twitch_dlp {
                ui.label(RichText::new(format!("Isolated twitch-dlp: {}", path.display())).small().color(OK));
            } else {
                let can_local = !busy && deps.npm.is_some();
                if ui.add_enabled(can_local, egui::Button::new("Install twitch-dlp locally")).clicked() {
                    install_local = true;
                }
                ui.add(egui::Label::new(RichText::new("Installs in the app data folder with npm; no sudo and no mise changes.").small().color(DIM)).wrap());
                if deps.npm.is_none() {
                    preview_message(ui, "npm is needed for the isolated installation. Install it with the system packages below.");
                }
            }
            let required = deps.required_packages();
            if !required.is_empty() {
                if deps.arch_like {
                    if ui.add_enabled(!busy, egui::Button::new(format!("Install required packages: {}", required.join(", ")))).clicked() {
                        install_packages = Some(required);
                    }
                    preview_message(ui, "Asks for system authorization with pkexec and installs only missing packages from the official Arch repositories.");
                } else {
                    let message = format!("Automatic package installation is available on Arch/Omarchy only. Install with your package manager: {}.", required.join(" "));
                    preview_message(ui, &message);
                }
            }
            let optional = deps.optional_packages();
            if !optional.is_empty() && deps.arch_like {
                if ui.add_enabled(!busy, egui::Button::new(format!("Install optional packages: {}", optional.join(", ")))).clicked() {
                    install_packages = Some(optional);
                }
            }
            if busy {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(14.0).color(ACCENT));
                    ui.label(RichText::new("Installer running…").small().color(DIM));
                });
            }
            if let Some((message, success)) = &self.tool_status {
                ui.add(egui::Label::new(RichText::new(message).small().color(if *success { OK } else { ALERT })).wrap());
            }
            });
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                verify = ui
                    .add_enabled(
                        !matches!(&self.app.engine, EngineStatus::Verifying)
                            && self.app.settings.browser.problem().is_none(),
                        egui::Button::new("Verify engine"),
                    )
                    .clicked();
                close = ui.button("Done").clicked();
            });
        });
        if install_local { self.start_local_tool_install(); }
        if let Some(packages) = install_packages { self.start_packages_install(packages); }
        if verify {
            self.app.verify_engine();
        }
        if close || response.should_close() {
            self.settings_open = false;
        }
    }

    fn close_modal(&mut self, context: &egui::Context) {
        match self.app.close {
            CloseState::Confirming => {
                let response =
                    egui::Modal::new(egui::Id::new("confirm-close")).show(context, |ui| {
                        ui.set_max_width(480.0);
                        ui.heading("Close TDLP?");
                        ui.add(
                            egui::Label::new(RichText::new(self.close_copy()).color(DIM)).wrap(),
                        );
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("Keep open").clicked() {
                                self.app.cancel_close();
                            }
                            if ui.button("Stop and Close").clicked() {
                                self.app.confirm_close();
                            }
                        });
                    });
                if response.should_close() {
                    self.app.cancel_close();
                }
            }
            CloseState::Closing => {
                egui::Modal::new(egui::Id::new("stopping")).show(context, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.add(egui::Spinner::new().size(16.0));
                        ui.add(
                            egui::Label::new(
                                RichText::new(
                                    "Stopping the active download and keeping partial files…",
                                )
                                .color(DIM),
                            )
                            .wrap(),
                        );
                    });
                });
            }
            _ => {}
        }
    }

    fn close_copy(&self) -> String {
        if self.app.needs_confirmation() {
            "Active downloads will stop. Partial files are kept. Saved jobs can be restarted from Queue."
                .to_owned()
        } else {
            "No downloads are running or waiting. Existing partial files will be kept.".to_owned()
        }
    }
}

const DOWNLOADERS: &[(Downloader, &str)] = &[
    (Downloader::Fetch, "Fetch"),
    (Downloader::Curl, "Curl"),
    (Downloader::Aria2c, "Aria2c"),
];
const AUDIO_POLICIES: &[(AudioPolicy, &str)] = &[
    (AudioPolicy::Auto, "Auto"),
    (AudioPolicy::Quality, "Quality"),
    (AudioPolicy::Any, "Any"),
    (AudioPolicy::SameFormat, "Same format"),
    (AudioPolicy::Off, "Off"),
];

fn option_label<T: Eq>(value: T, choices: &[(T, &'static str)]) -> &'static str {
    choices.iter().find(|(key, _)| *key == value).map_or("Other", |(_, text)| text)
}

fn option_combo<T: Copy + Eq>(ui: &mut egui::Ui, name: &str, value: &mut T, choices: &[(T, &'static str)]) {
    let label = ui.strong(name);
    let selected = option_label(*value, choices);
    egui::ComboBox::from_id_salt(name)
        .width(ui.available_width())
        .selected_text(selected)
        .show_ui(ui, |ui| {
            for &(key, text) in choices {
                ui.selectable_value(value, key, text);
            }
        })
        .response
        .labelled_by(label.id);
}

fn single_line(value: &mut String) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(value)
        .vertical_align(Align::Center)
        .margin(egui::Margin::symmetric(10, 4))
        .min_size(egui::vec2(0.0, 36.0))
}

fn draft_field(ui: &mut egui::Ui, name: &str, value: &mut String, hint: &str) -> bool {
    let label = ui.label(RichText::new(name).strong());
    ui.add_sized(
        [ui.available_width(), 36.0],
        single_line(value).hint_text(hint),
    )
    .labelled_by(label.id)
    .changed()
}

// Keep controller contracts intact. Translate its display strings here;
// other details are diagnostics supplied by the engine or OS.
fn display_detail(detail: &str) -> String {
    match detail {
        "Escribe la ruta del ejecutable de twitch-dlp." => "Enter the twitch-dlp executable path.",
        "La versión de Node solo admite letras, números, puntos, guiones y guiones bajos." =>
            "Use only letters, numbers, periods, hyphens, and underscores in the Node version.",
        "twitch-dlp no devolvió ninguna calidad." => "twitch-dlp did not report any playable formats.",
        "Comprueba y verifica twitch-dlp antes de preparar la descarga." => "Verify twitch-dlp before downloading.",
        "Consulta un enlace válido antes de añadir la descarga." => "Look up a valid link before downloading.",
        "Consulta el enlace para elegir una calidad." => "Look up the link to choose a quality.",
        "FFmpeg no está disponible: hace falta para montar los VODs. Los clips sí se pueden descargar." =>
            "FFmpeg is required for VOD downloads. Clips are still available.",
        "Elige una carpeta de destino." => "Choose a destination folder.",
        other => {
            if let Some(error) = other.strip_prefix("No se pudo resolver la carpeta de destino: ") {
                return format!("Could not resolve the destination folder: {error}").replace('·', ",");
            }
            other
        }
    }.replace('·', ",")
}

fn process_actions(ui: &mut egui::Ui, job: &JobView, action: &mut Option<Action>) {
    let label = match job.state {
        JobState::Running => "Pause",
        JobState::Paused => "Resume",
        _ => return,
    };
    if ui.button("Cancel download").clicked() {
        *action = Some(Action::Cancel(job.id));
    }
    if ui.button(label).clicked() {
        *action = Some(Action::TogglePause(job.id));
    }
}

fn transfer_label(ui: &mut egui::Ui, job: &JobView, transfer: Transfer) {
    fn size(bytes: u64) -> String {
        let mut value = bytes as f64;
        for unit in ["B", "KiB", "MiB", "GiB", "TiB"] {
            if value < 1024.0 || unit == "TiB" {
                return format!("{value:.1} {unit}");
            }
            value /= 1024.0;
        }
        unreachable!()
    }

    let mut parts = Vec::new();
    if let Some(bytes) = transfer.bytes {
        parts.push(size(bytes));
    }
    if matches!(job.state, JobState::Running) {
        if let Some(rate) = transfer.bytes_per_second {
            parts.push(format!("{}/s", size(rate)));
        }
        if let Some(seconds) = transfer.eta_seconds {
            parts.push(format!("Time left {:02}:{:02}", seconds / 60, seconds % 60));
        }
    }
    if !parts.is_empty() {
        preview_message(ui, &parts.join("  ·  "));
    }
}

fn job_card(ui: &mut egui::Ui, job: &JobView, transfer: Option<Transfer>, action: &mut Option<Action>) {
    let stopping = transfer.is_some() && matches!(job.state, JobState::Cancelled);
    frost(egui::Frame::group(ui.style())).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::Label::new(RichText::new(label_of(job)).strong().color(TEXT)).wrap());
            let status = if job.retrying { "Waiting for channel" } else { state_label(&job.state) };
            ui.label(RichText::new(status).color(if job.retrying { PURPLE } else { state_color(&job.state) }));
        });
        ui.add(egui::Label::new(RichText::new(meta(job)).small().color(DIM)).wrap());
        if let JobState::Failed { problem } = &job.state {
            warning(ui, display_detail(&problem.detail));
        }
        if stopping {
            return;
        }
        if let Some(sample) = transfer {
            transfer_label(ui, job, sample);
        }
        if matches!(job.state, JobState::Running | JobState::Paused) {
            match job.progress.percent() {
                Some(percent) => {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        ui.label(RichText::new(format!("{percent}%")).color(TEXT));
                        ui.add(
                            egui::ProgressBar::new(f32::from(percent) / 100.0)
                                .desired_width(ui.available_width())
                                .desired_height(6.0)
                                .corner_radius(0)
                                .fill(ACCENT),
                        );
                    });
                }
                None if matches!(job.state, JobState::Paused) => {}
                None => {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(14.0).color(ACCENT));
                        ui.add(
                            egui::Label::new(RichText::new("Progress unavailable").color(TEXT))
                                .wrap(),
                        );
                    });
                }
            }
        }
        if matches!(job.state, JobState::Finished { .. }) {
            ui.label(
                RichText::new("Saved to the destination folder.")
                    .small()
                    .color(OK),
            );
        }
        if matches!(job.state, JobState::Cancelled | JobState::Failed { .. }) {
            ui.add(
                egui::Label::new(
                    RichText::new("Partial files are kept unless you discard them.")
                        .small()
                        .color(DIM),
                )
                .wrap(),
            );
        }
        ui.horizontal_wrapped(|ui| {
            process_actions(ui, job, action);
            if job.can_retry
                && ui
                    .button(if job.resumable { "Resume" } else { "Retry" })
                    .clicked()
            {
                *action = Some(Action::Retry(job.id));
            }
            if matches!(job.state, JobState::Cancelled | JobState::Failed { .. }) && job.resumable
                && ui.button("Repair download").clicked()
            {
                *action = Some(Action::Repair(job.id));
            }
            if matches!(job.state, JobState::Cancelled | JobState::Failed { .. })
                && ui.button("Discard partial files").clicked()
            {
                *action = Some(Action::Discard(job.id));
            }
        });
    });
    ui.add_space(6.0);
}

fn dependency_row(ui: &mut egui::Ui, name: &str, available: bool, purpose: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(name).strong());
        ui.label(RichText::new(if available { "Ready" } else { "Missing" }).small().color(if available { OK } else { ALERT }));
        ui.label(RichText::new(purpose).small().color(DIM));
    });
}

fn engine_badge(status: &EngineStatus) -> (String, Color32) {
    match status {
        EngineStatus::Verifying => ("Engine: checking…".to_owned(), DIM),
        EngineStatus::Ready {
            version,
            ffmpeg: true,
        } => (format!("Engine: verified ({version})"), OK),
        EngineStatus::Ready {
            version,
            ffmpeg: false,
        } => (
            format!("Engine: verified ({version}), FFmpeg unavailable"),
            ALERT,
        ),
        EngineStatus::Failed(_) => ("Engine: verification failed".to_owned(), ALERT),
    }
}

fn kind_label(kind: LinkKind) -> &'static str {
    match kind {
        LinkKind::Vod => "VOD",
        LinkKind::Clip => "Clip",
    }
}

fn state_label(state: &JobState) -> &'static str {
    match state {
        JobState::Queued => "Waiting",
        JobState::Running => "Downloading",
        JobState::Paused => "Paused",
        JobState::Finished { .. } => "Finished",
        JobState::Failed { .. } => "Failed",
        JobState::Cancelled => "Cancelled",
        JobState::Discarded => "Partial files discarded",
    }
}

fn state_color(state: &JobState) -> Color32 {
    match state {
        JobState::Running => PURPLE,
        JobState::Finished { .. } => OK,
        JobState::Failed { .. } => ALERT,
        _ => DIM,
    }
}

fn tail(address: &str) -> &str {
    address
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default()
}

fn label_of(job: &JobView) -> String {
    if job.live_minutes.is_some() {
        return format!("Live: {}", tail(&job.link));
    }
    if let Ok(url) = url::Url::parse(&job.link)
        && url.host_str() == Some("player.twitch.tv")
        && let Some((_, value)) = url.query_pairs().find(|(key, _)| key == "video")
    {
        return format!(
            "{}: {}",
            kind_label(job.kind),
            value.trim_start_matches('v')
        );
    }
    let name = tail(&job.link);
    if name.is_empty() {
        kind_label(job.kind).to_owned()
    } else {
        format!("{}: {name}", kind_label(job.kind))
    }
}

fn recording_meta(minutes: u32, quality: Option<&str>) -> String {
    let quality = quality.unwrap_or("best quality");
    format!("Record now, Streamlink, {quality}, {minutes} min")
}

fn saved_meta(job: &super::storage::Record) -> String {
    if let Some(minutes) = job.live_minutes {
        return recording_meta(minutes, (!job.format.is_empty()).then_some(job.format.as_str()));
    }
    let mut details = String::new();
    if twitch_dlp_ui::Link::parse(&job.link).is_ok_and(|link| link.is_live()) {
        details.push_str("From start, ");
    }
    details.push_str(if job.format.is_empty() { "Best available" } else { &job.format });
    if let (Some(start), Some(end)) = (&job.start, &job.end) {
        details.push_str(&format!(", {start}–{end}"));
    }
    if let Some(rate) = job.rate {
        details.push_str(&format!(", {rate} KiB/s"));
    }
    // Stored names use lower-case words separated by underscores.
    let audio = job.audio_policy.replace('_', " ");
    let downloader = DOWNLOADERS.iter().find(|(_, label)| label.eq_ignore_ascii_case(&job.downloader));
    let policy = AUDIO_POLICIES.iter().find(|(_, label)| label.eq_ignore_ascii_case(&audio));
    append_options(
        &mut details,
        downloader.map_or(Downloader::Fetch, |&(key, _)| key),
        policy.map_or(AudioPolicy::Auto, |&(key, _)| key),
        job.keep_fragments,
    );
    if let Some(minutes) = job.wait_minutes { details.push_str(&format!(", wait up to {minutes} min")); }
    details
}

fn meta(job: &JobView) -> String {
    if let Some(minutes) = job.live_minutes {
        return recording_meta(minutes, job.format.as_deref());
    }
    let quality = job
        .format
        .clone()
        .unwrap_or_else(|| "Best available".to_owned());
    let mut details = match (job.section, job.kind) {
        (Some((start, twitch_dlp_ui::Section::OPEN_END)), _) => {
            format!("{quality}, from {} to end", clock(start))
        }
        (Some((start, end)), _) => format!("{quality}, {}–{}", clock(start), clock(end)),
        (None, LinkKind::Clip) => format!("{quality}, full clip"),
        (None, LinkKind::Vod) => format!("{quality}, full VOD"),
    };
    append_options(&mut details, job.downloader, job.audio_policy, job.keep_fragments);
    if let Some(minutes) = job.wait_minutes { details.push_str(&format!(", wait up to {minutes} min")); }
    details
}

fn append_options(details: &mut String, downloader: Downloader, audio: AudioPolicy, keep: bool) {
    if downloader != Downloader::Fetch {
        details.push_str(", ");
        details.push_str(option_label(downloader, DOWNLOADERS));
    }
    if audio != AudioPolicy::Auto {
        details.push_str(", audio: ");
        details.push_str(option_label(audio, AUDIO_POLICIES));
    }
    if keep {
        details.push_str(", keep fragments");
    }
}

fn format_label(id: &str, formats: &[twitch_dlp_ui::Format]) -> String {
    formats
        .iter()
        .find(|format| format.id == id)
        .map(|format| {
            let mut label = format
                .resolution
                .clone()
                .unwrap_or_else(|| format.id.clone());
            if let Some(fps) = &format.fps {
                label.push_str(&format!(", {fps} fps"));
            }
            format!("{label} ({})", format.id)
        })
        .unwrap_or_else(|| id.to_owned())
}

fn clock(seconds: u32) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

#[cfg(test)]
mod style_tests {
    use super::*;

    #[test]
    fn swap_interval_only_avoids_waiting_on_linux_wayland() {
        use std::ffi::OsStr;
        let wayland = Some(OsStr::new("wayland-1"));
        assert!(!wait_for_vsync(true, None, Some(OsStr::new("wayland")), wayland));
        assert!(wait_for_vsync(true, None, None, None));
        assert!(wait_for_vsync(true, None, Some(OsStr::new("x11")), wayland));
        assert!(wait_for_vsync(false, None, None, wayland));
        assert!(wait_for_vsync(true, Some(OsStr::new("1")), None, wayland));
        assert!(!wait_for_vsync(false, Some(OsStr::new("0")), None, None));
    }

    #[test]
    fn light_theme_keeps_emphasis_and_selection_readable() {
        let context = egui::Context::default();
        style(&context);
        let visuals = &context.style().visuals;
        assert_eq!(visuals.strong_text_color(), TEXT);
        let luminance = |color: Color32| {
            let linear = egui::Rgba::from(color);
            0.2126 * linear.r() + 0.7152 * linear.g() + 0.0722 * linear.b()
        };
        assert!(1.05 / (luminance(PURPLE) + 0.05) >= 4.5);
        for ink in [TEXT, DIM, ALERT, OK, state_color(&JobState::Running)] {
            assert!((luminance(SELECTED) + 0.05) / (luminance(ink) + 0.05) >= 4.5, "{ink:?}");
        }
        assert!((luminance(visuals.selection.bg_fill) + 0.05) / (luminance(TEXT) + 0.05) >= 4.5);
    }
}
