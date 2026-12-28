//! egui window: layout, Spanish copy and the few widgets that need to talk to
//! the native file chooser.
//!
//! Every decision (verification, lookup fallback, queue and close flow) lives
//! in [`super::controller`]. This file only draws it and forwards clicks, so the
//! window stays responsive while the worker runs the engine.

use std::time::Duration;

use eframe::egui::{self, Align, Color32, Layout, RichText, Vec2};
use twitch_dlp_ui::{JobId, JobState, LinkKind};

use super::{
    controller::{App, CloseState, EngineStatus, Extent, LookupState},
    service::{JobView, Service},
    settings::EngineSettings,
};

const DIM: Color32 = Color32::from_rgb(0xc8, 0xba, 0xd7);
const ALERT: Color32 = Color32::from_rgb(0xff, 0xce, 0xab);
const ACCENT: Color32 = Color32::from_rgb(0xdb, 0xc3, 0xff);
const OK: Color32 = Color32::from_rgb(0xb8, 0xe0, 0xb0);
const FILL: Color32 = Color32::from_rgb(0x17, 0x13, 0x21);
const PANE: Color32 = Color32::from_rgb(0x21, 0x1b, 0x2e);
const FIELD: Color32 = Color32::from_rgb(0x1a, 0x15, 0x25);

/// Opens the desktop window. Returns when the window has been closed.
pub fn run(settings: EngineSettings) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("twitch dlp ui")
            .with_app_id("twitch-dlp-ui")
            .with_inner_size([1000.0, 760.0])
            .with_min_inner_size([380.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native(
        "twitch dlp ui",
        options,
        Box::new(move |creation| {
            let context = creation.egui_ctx.clone();
            style(&context);
            let engine = settings
                .engine()
                .unwrap_or_else(|| twitch_dlp_ui::Engine::new("twitch-dlp"));
            let repaint = context.clone();
            let service = Service::spawn(engine, move || repaint.request_repaint());
            Ok(Box::new(Window {
                app: App::new(service, settings),
                settings_open: false,
            }))
        }),
    )
}

fn style(context: &egui::Context) {
    context.set_theme(egui::ThemePreference::Dark);
    let mut style = (*context.style()).clone();
    let visuals = &mut style.visuals;
    visuals.panel_fill = FILL;
    visuals.window_fill = PANE;
    visuals.extreme_bg_color = FIELD;
    visuals.faint_bg_color = PANE;
    visuals.override_text_color = Some(Color32::from_rgb(0xf0, 0xea, 0xfb));
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke.color = Color32::from_rgb(0x26, 0x16, 0x37);
    visuals.hyperlink_color = ACCENT;
    visuals.widgets.inactive.weak_bg_fill = FIELD;
    visuals.widgets.inactive.bg_fill = FIELD;
    visuals.widgets.hovered.weak_bg_fill = PANE;
    visuals.widgets.active.weak_bg_fill = ACCENT;
    visuals.widgets.active.fg_stroke.color = Color32::from_rgb(0x26, 0x16, 0x37);
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(11.0, 6.0);
    style.spacing.interact_size.y = 30.0;
    context.set_style(style);
}

struct Window {
    app: App<Service>,
    settings_open: bool,
}

#[derive(Clone, Copy)]
enum Action {
    Cancel(JobId),
    Retry(JobId),
    Discard(JobId),
}

impl eframe::App for Window {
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

impl Window {
    fn busy_lookup(&self) -> bool {
        matches!(self.app.lookup, LookupState::Loading)
    }

    fn paint(&mut self, context: &egui::Context) {
        let chrome = egui::Frame::side_top_panel(&context.style())
            .inner_margin(egui::Margin::symmetric(18, 9));
        egui::TopBottomPanel::top("cabecera")
            .frame(chrome)
            .show(context, |ui| self.header(ui));
        egui::TopBottomPanel::bottom("pie")
            .frame(chrome)
            .show(context, |ui| self.footer(ui));
        egui::CentralPanel::default()
            .frame(
                egui::Frame::central_panel(&context.style()).inner_margin(egui::Margin::same(20)),
            )
            .show(context, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if ui.available_width() >= 760.0 {
                            ui.columns(2, |columns| {
                                self.prepare(&mut columns[0]);
                                self.queue(&mut columns[1]);
                            });
                        } else {
                            self.prepare(ui);
                            ui.add_space(14.0);
                            ui.separator();
                            ui.add_space(12.0);
                            self.queue(ui);
                        }
                    });
            });
        self.settings_modal(context);
        self.close_modal(context);
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("twitch dlp ui")
                    .size(20.0)
                    .strong()
                    .color(ACCENT),
            );
            ui.label(RichText::new("Descargas de Twitch").color(DIM));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Cerrar").clicked() {
                    self.app.request_close();
                }
                if ui.button("Ajustes del motor").clicked() {
                    self.settings_open = true;
                }
                let (text, color) = engine_badge(&self.app.engine);
                ui.label(RichText::new(text).color(color));
            });
        });
        ui.add_space(2.0);
    }

    fn footer(&mut self, ui: &mut egui::Ui) {
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Destino").color(DIM));
            ui.add(egui::Label::new(RichText::new(&self.app.destination).monospace()).wrap());
            if let Some(notice) = &self.app.notice {
                ui.label(RichText::new(notice).color(ACCENT));
            }
        });
        ui.add_space(2.0);
    }

    fn prepare(&mut self, ui: &mut egui::Ui) {
        ui.heading(RichText::new("Preparar descarga").size(24.0));
        ui.add(
            egui::Label::new(
                RichText::new(
                    "Pega un enlace de VOD de Twitch o TwitchTracker, o un clip de Twitch.",
                )
                .color(DIM),
            )
            .wrap(),
        );
        ui.add_space(8.0);
        self.link_row(ui);
        ui.add_space(8.0);
        self.lookup_status(ui);
        ui.add_space(12.0);
        self.draft(ui);
    }

    fn link_row(&mut self, ui: &mut egui::Ui) {
        let mut text = self.app.link_text.clone();
        let mut asked = false;
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 120.0).max(110.0);
            let edit = ui.add_sized(
                [width, 30.0],
                egui::TextEdit::singleline(&mut text)
                    .hint_text("https://www.twitch.tv/videos/…")
                    .desired_width(f32::INFINITY),
            );
            let entered =
                edit.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            let enabled = self.app.can_lookup();
            if ui
                .add_enabled(enabled, egui::Button::new("Consultar"))
                .clicked()
                || (entered && enabled)
            {
                asked = true;
            }
        });
        if text != self.app.link_text {
            self.app.edit_link(&text);
        }
        if asked {
            self.app.lookup();
        }
    }

    fn lookup_status(&mut self, ui: &mut egui::Ui) {
        let mut retry = false;
        let mut ask_automatic = false;
        let mut open_settings = false;
        let state = self.app.lookup.clone();
        match &state {
            LookupState::Idle => match &self.app.engine {
                EngineStatus::Verifying => {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(14.0));
                        ui.label("Comprobando twitch-dlp…");
                    });
                }
                EngineStatus::Failed(problem) => {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("El motor no arranca: {}", problem.detail))
                                .color(ALERT),
                        )
                        .wrap(),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "Revisa la ruta del ejecutable o su instalación. La app no instala nada ni cambia Node por su cuenta.",
                            )
                            .color(DIM),
                        )
                        .wrap(),
                    );
                    open_settings = ui.button("Ajustes del motor").clicked();
                }
                EngineStatus::Ready { .. } => {
                    if let Some(problem) = &self.app.ffmpeg_problem {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "FFmpeg no está disponible: {problem} Podrás descargar clips, no VODs."
                                ))
                                .color(ALERT),
                            )
                            .wrap(),
                        );
                    }
                    ui.label(
                        RichText::new("Consulta el enlace para elegir una calidad.").color(DIM),
                    );
                }
            },
            LookupState::Loading => {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(14.0));
                    ui.label("Consultando el enlace y sus calidades…");
                });
            }
            LookupState::Ready => {
                ui.label(
                    RichText::new(format!(
                        "{} calidades devueltas por twitch-dlp.",
                        self.app.formats.len()
                    ))
                    .color(OK),
                );
            }
            LookupState::ListingFailed(problem) => {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "No pudimos listar las calidades: {}",
                            problem.detail
                        ))
                        .color(ALERT),
                    )
                    .wrap(),
                );
                ui.label(
                    RichText::new(
                        "Puedes reintentar o elegir «Mejor disponible» para que twitch-dlp decida.",
                    )
                    .color(DIM),
                );
                ui.horizontal_wrapped(|ui| {
                    retry = ui.button("Reintentar").clicked();
                    ask_automatic = ui.button("Mejor disponible").clicked();
                });
            }
            LookupState::Unavailable(detail) => {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "twitch-dlp indica que este contenido no está disponible: {detail}"
                        ))
                        .color(ALERT),
                    )
                    .wrap(),
                );
                ui.label(
                    RichText::new(
                        "Aquí el motor respondió. Comprueba el enlace o prueba otro contenido.",
                    )
                    .color(DIM),
                );
            }
            LookupState::EngineFailed(problem) => {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "El motor no llegó a ejecutarse al consultar: {}",
                            problem.detail
                        ))
                        .color(ALERT),
                    )
                    .wrap(),
                );
                open_settings = ui.button("Ajustes del motor").clicked();
            }
            LookupState::LinkFailed(problem) => {
                ui.add(egui::Label::new(RichText::new(&problem.detail).color(ALERT)).wrap());
            }
        }
        if self.app.best_available() {
            ui.label(
                RichText::new(
                    "Se descargará con el modo automático de twitch-dlp: la calidad la elige el motor.",
                )
                .color(ACCENT),
            );
        }
        if retry {
            self.app.lookup();
        }
        if ask_automatic {
            self.app.choose_best_available();
        }
        if open_settings {
            self.settings_open = true;
        }
    }

    fn draft(&mut self, ui: &mut egui::Ui) {
        let Some(link) = self.app.link().cloned() else {
            return;
        };
        let is_clip = link.kind() == LinkKind::Clip;
        egui::Frame::group(ui.style()).fill(PANE).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(kind_label(link.kind()))
                        .color(ACCENT)
                        .strong(),
                );
                ui.add(egui::Label::new(RichText::new(link.as_str()).small().color(DIM)).wrap());
            });
        });
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Calidad").strong());
            if self.app.best_available() {
                ui.label(RichText::new("Mejor disponible (modo automático)").color(ACCENT));
            } else {
                self.format_combo(ui);
            }
        });
        ui.add_space(6.0);
        if is_clip {
            ui.label(
                RichText::new("El clip se descarga completo, sin controles de recorte.").color(DIM),
            );
        } else {
            let mut extent = self.app.extent();
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Contenido").strong());
                ui.radio_value(&mut extent, Extent::Full, "VOD completo");
                ui.radio_value(&mut extent, Extent::Range, "Tramo");
            });
            if extent != self.app.extent() {
                self.app.set_extent(extent);
            }
            if self.app.extent() == Extent::Range {
                self.range_fields(ui);
            }
        }
        ui.add_space(8.0);
        self.destination_row(ui);
        ui.add_space(10.0);
        let mut add = false;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    self.app.can_enqueue(),
                    egui::Button::new(RichText::new("Añadir a la cola").strong()),
                )
                .clicked()
            {
                add = true;
            }
            ui.add(egui::Label::new(RichText::new(self.draft_hint()).small().color(DIM)).wrap());
        });
        if add {
            self.app.enqueue();
        }
    }

    fn format_combo(&mut self, ui: &mut egui::Ui) {
        if self.app.formats.is_empty() {
            ui.label(RichText::new("Sin calidades").color(DIM));
            return;
        }
        let selected = self
            .app
            .selected_format()
            .map(|id| format_label(id, &self.app.formats))
            .unwrap_or_else(|| "Elige una calidad".to_owned());
        let mut chosen = None;
        egui::ComboBox::from_id_salt("calidad")
            .selected_text(selected)
            .show_ui(ui, |ui| {
                for format in &self.app.formats {
                    let label = format_label(&format.id, &self.app.formats);
                    let current = self.app.selected_format() == Some(format.id.as_str());
                    if ui.selectable_label(current, label).clicked() {
                        chosen = Some(format.id.clone());
                    }
                }
            });
        if let Some(id) = chosen {
            self.app.select_format(Some(&id));
        }
    }

    fn range_fields(&mut self, ui: &mut egui::Ui) {
        let mut start = self.app.start.clone();
        let mut end = self.app.end.clone();
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label("Desde");
            ui.add_sized(
                [96.0, 28.0],
                egui::TextEdit::singleline(&mut start).hint_text("00:15:00"),
            );
            ui.label("Hasta");
            ui.add_sized(
                [96.0, 28.0],
                egui::TextEdit::singleline(&mut end).hint_text("00:25:00"),
            );
        });
        if start != self.app.start || end != self.app.end {
            self.app.set_range(&start, &end);
        }
        ui.add(
            egui::Label::new(
                RichText::new(
                    "El corte es aproximado: twitch-dlp corta por fragmentos y puede incluir unos segundos de más o de menos.",
                )
                .small()
                .color(DIM),
            )
            .wrap(),
        );
        if let Some(problem) = &self.app.section_problem {
            ui.label(RichText::new(problem).color(ALERT));
        }
    }

    fn destination_row(&mut self, ui: &mut egui::Ui) {
        let mut destination = self.app.destination.clone();
        let mut browse = false;
        ui.label(RichText::new("Carpeta de destino").strong());
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 130.0).max(110.0);
            ui.add_sized(
                [width, 30.0],
                egui::TextEdit::singleline(&mut destination).desired_width(f32::INFINITY),
            );
            browse = ui.button("Elegir carpeta…").clicked();
        });
        if browse && let Some(folder) = rfd::FileDialog::new().pick_folder() {
            destination = folder.display().to_string();
        }
        if destination != self.app.destination {
            self.app.set_destination(&destination);
        }
    }

    fn draft_hint(&self) -> String {
        if self
            .app
            .link()
            .is_some_and(|link| link.kind() == LinkKind::Vod)
            && self.app.ffmpeg_problem.is_some()
        {
            return "FFmpeg no está disponible: los VODs no se pueden montar.".to_owned();
        }
        "Solo se ejecuta una descarga a la vez; las demás esperan en la cola.".to_owned()
    }

    fn queue(&mut self, ui: &mut egui::Ui) {
        let jobs = self.app.jobs.clone();
        let active = self.app.active;
        let waiting = jobs
            .iter()
            .filter(|job| matches!(job.state, JobState::Queued))
            .count();
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.heading(RichText::new("Cola de descargas").size(22.0));
            ui.label(
                RichText::new(format!("{waiting} en espera"))
                    .small()
                    .color(DIM),
            );
        });
        if jobs.is_empty() {
            ui.add(
                egui::Label::new(
                    RichText::new("Todavía no hay descargas en esta sesión.").color(DIM),
                )
                .wrap(),
            );
            return;
        }
        for job in &jobs {
            if Some(job.id) != active && matches!(job.state, JobState::Queued) {
                continue;
            }
            job_card(ui, job, &mut action);
        }
        let pending: Vec<&JobView> = jobs
            .iter()
            .filter(|job| Some(job.id) != active && matches!(job.state, JobState::Queued))
            .collect();
        if !pending.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new("En espera").small().color(DIM));
            for job in pending {
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::Label::new(RichText::new(meta(job)).small()).wrap());
                    if ui.small_button("Quitar").clicked() {
                        action = Some(Action::Cancel(job.id));
                    }
                });
            }
        }
        match action {
            Some(Action::Cancel(id)) => {
                self.app.cancel_job(id);
            }
            Some(Action::Retry(id)) => {
                self.app.retry_job(id);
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
        let response = egui::Modal::new(egui::Id::new("ajustes")).show(context, |ui| {
            ui.set_max_width(500.0);
            ui.heading("Configurar twitch-dlp");
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "La app comprueba el ejecutable y sus dependencias. No instala nada ni cambia Node por su cuenta.",
                    )
                    .color(DIM),
                )
                .wrap(),
            );
            ui.add_space(8.0);
            ui.label(RichText::new("Ruta del ejecutable").strong());
            ui.add(
                egui::TextEdit::singleline(&mut self.app.settings.executable)
                    .hint_text("twitch-dlp")
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(6.0);
            ui.label(RichText::new("Versión de Node con mise (opcional)").strong());
            ui.add(
                egui::TextEdit::singleline(&mut self.app.settings.node)
                    .hint_text("por ejemplo 26.13.0")
                    .desired_width(f32::INFINITY),
            );
            if let Some(problem) = self.app.settings.node_problem() {
                ui.add(egui::Label::new(RichText::new(problem).color(ALERT)).wrap());
            }
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "Sin versión se usa node del sistema. Con versión se ejecuta mise exec node@VERSIÓN -- twitch-dlp …",
                    )
                    .small()
                    .color(DIM),
                )
                .wrap(),
            );
            ui.add_space(8.0);
            let (text, color) = engine_badge(&self.app.engine);
            ui.label(RichText::new(text).color(color));
            if let Some(problem) = &self.app.ffmpeg_problem {
                ui.add(egui::Label::new(RichText::new(problem).small().color(ALERT)).wrap());
            }
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                verify = ui
                    .add_enabled(
                        !matches!(&self.app.engine, EngineStatus::Verifying),
                        egui::Button::new("Probar arranque"),
                    )
                    .clicked();
                close = ui.button("Volver").clicked();
            });
        });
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
                let response = egui::Modal::new(egui::Id::new("cerrar")).show(context, |ui| {
                    ui.set_max_width(480.0);
                    ui.heading("¿Cerrar twitch dlp ui?");
                    ui.add(egui::Label::new(RichText::new(self.close_copy()).color(DIM)).wrap());
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Seguir en la app").clicked() {
                            self.app.cancel_close();
                        }
                        if ui.button("Detener y cerrar").clicked() {
                            self.app.confirm_close();
                        }
                    });
                });
                if response.should_close() {
                    self.app.cancel_close();
                }
            }
            CloseState::Closing => {
                egui::Modal::new(egui::Id::new("deteniendo")).show(context, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.add(egui::Spinner::new().size(16.0));
                        ui.add(
                            egui::Label::new(
                                RichText::new(
                                    "Deteniendo la descarga activa y conservando sus parciales…",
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
            "Se detendrá la descarga activa, si la hay, y se perderá la cola pendiente. Los archivos parciales se conservarán."
                .to_owned()
        } else {
            "No hay descargas en curso ni en espera. Los archivos parciales ya guardados se conservarán."
                .to_owned()
        }
    }
}

fn job_card(ui: &mut egui::Ui, job: &JobView, action: &mut Option<Action>) {
    egui::Frame::group(ui.style()).fill(FILL).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::Label::new(RichText::new(label_of(job)).strong()).wrap());
            ui.label(RichText::new(state_label(&job.state)).color(state_color(&job.state)));
        });
        ui.add(egui::Label::new(RichText::new(meta(job)).small().color(DIM)).wrap());
        if let JobState::Failed { problem } = &job.state {
            ui.add(egui::Label::new(RichText::new(&problem.detail).small().color(ALERT)).wrap());
        }
        if matches!(job.state, JobState::Running) {
            // Only what the engine actually reported; a clip has no
            // percentage, so the bar stays indeterminate.
            match job.progress.percent() {
                Some(percent) => {
                    ui.add(
                        egui::ProgressBar::new(f32::from(percent) / 100.0)
                            .text(format!("{percent} %")),
                    );
                }
                None => {
                    ui.add(
                        egui::ProgressBar::new(0.0)
                            .animate(true)
                            .text("Progreso no disponible"),
                    );
                }
            }
        }
        if matches!(job.state, JobState::Finished { .. }) {
            ui.label(
                RichText::new("Archivo guardado en la carpeta de destino.")
                    .small()
                    .color(OK),
            );
        }
        if matches!(job.state, JobState::Cancelled | JobState::Failed { .. }) {
            ui.add(
                egui::Label::new(
                    RichText::new("Los parciales se conservan. Descartarlos es una acción aparte.")
                        .small()
                        .color(DIM),
                )
                .wrap(),
            );
        }
        ui.horizontal_wrapped(|ui| {
            if matches!(job.state, JobState::Running) && ui.button("Cancelar descarga").clicked() {
                *action = Some(Action::Cancel(job.id));
            }
            if job.can_retry
                && ui
                    .button(if job.resumable {
                        "Reanudar"
                    } else {
                        "Reintentar"
                    })
                    .clicked()
            {
                *action = Some(Action::Retry(job.id));
            }
            if matches!(job.state, JobState::Cancelled | JobState::Failed { .. })
                && ui.button("Descartar parciales").clicked()
            {
                *action = Some(Action::Discard(job.id));
            }
        });
    });
    ui.add_space(6.0);
}

fn engine_badge(status: &EngineStatus) -> (String, Color32) {
    match status {
        EngineStatus::Verifying => ("Motor: comprobando…".to_owned(), DIM),
        EngineStatus::Ready {
            version,
            ffmpeg: true,
        } => (format!("Motor: verificado ({version})"), OK),
        EngineStatus::Ready {
            version,
            ffmpeg: false,
        } => (
            format!("Motor: verificado ({version}) · FFmpeg no disponible"),
            ALERT,
        ),
        EngineStatus::Failed(_) => ("Motor: no arranca".to_owned(), ALERT),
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
        JobState::Queued => "En espera",
        JobState::Running => "Descargando",
        JobState::Finished { .. } => "Terminada",
        JobState::Failed { .. } => "Interrumpida",
        JobState::Cancelled => "Cancelada",
        JobState::Discarded => "Parciales descartados",
    }
}

fn state_color(state: &JobState) -> Color32 {
    match state {
        JobState::Running => ACCENT,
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
    let name = tail(&job.link);
    if name.is_empty() {
        kind_label(job.kind).to_owned()
    } else {
        format!("{} · {name}", kind_label(job.kind))
    }
}

fn meta(job: &JobView) -> String {
    let quality = job
        .format
        .clone()
        .unwrap_or_else(|| "Mejor disponible".to_owned());
    match (job.section, job.kind) {
        (Some((start, end)), _) => format!("{quality} · {}–{}", clock(start), clock(end)),
        (None, LinkKind::Clip) => format!("{quality} · Clip completo"),
        (None, LinkKind::Vod) => format!("{quality} · VOD completo"),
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
                label.push_str(&format!(" · {fps} fps"));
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
