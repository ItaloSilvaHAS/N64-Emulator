use crate::emulator::EmulatorSession;
use crate::library::{GameEntry, GameLibrary};
use eframe::egui;
use std::path::Path;
use std::time::Duration;

const CARD_WIDTH: f32 = 180.0;
const COVER_HEIGHT: f32 = 240.0;

struct GameCard {
    entry: GameEntry,
    cover: Option<egui::TextureHandle>,
}

pub struct LauncherApp {
    library_dir: String,
    cards: Vec<GameCard>,
    selected: Option<usize>,
    session: Option<EmulatorSession>,
    error: Option<String>,
    start_error: Option<String>,
}

pub fn run(directory: String) -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1000.0, 720.0])
            .with_title("N64 Emulator"),
        ..Default::default()
    };

    eframe::run_native(
        "N64 Emulator",
        options,
        Box::new(move |cc| Ok(Box::new(LauncherApp::new(&cc.egui_ctx, directory)))),
    )
    .map_err(|error| format!("Falha ao abrir a janela: {error}"))
}

impl LauncherApp {
    fn new(ctx: &egui::Context, library_dir: String) -> Self {
        let mut cards = Vec::new();
        let mut error = None;

        match GameLibrary::scan(&library_dir) {
            Ok(library) => {
                for entry in library.games {
                    let cover = entry
                        .cover_path
                        .as_deref()
                        .and_then(|path| load_cover(ctx, path));
                    cards.push(GameCard { entry, cover });
                }
            }
            Err(message) => error = Some(message),
        }

        Self {
            library_dir,
            cards,
            selected: None,
            session: None,
            error,
            start_error: None,
        }
    }
}

impl eframe::App for LauncherApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let mut start_requested = false;
        let mut stop_requested = false;
        let mut clicked: Option<usize> = None;
        let snapshot = self.session.as_ref().map(|session| session.snapshot());

        egui::TopBottomPanel::top("topo").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.heading("N64 Emulator");
            ui.label(format!(
                "Biblioteca: {} ({} jogos)",
                self.library_dir,
                self.cards.len()
            ));
            ui.add_space(6.0);
        });

        egui::TopBottomPanel::bottom("rodape").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                match self.selected {
                    Some(index) => {
                        ui.label(format!("Selecionado: {}", self.cards[index].entry.title));
                        if ui.button("Iniciar").clicked() {
                            start_requested = true;
                        }
                    }
                    None => {
                        ui.label("Clique em um jogo para selecionar (duplo clique inicia).");
                    }
                }
                if snapshot.as_ref().is_some_and(|s| s.running)
                    && ui.button("Parar").clicked()
                {
                    stop_requested = true;
                }
            });

            if let Some(message) = &self.start_error {
                ui.colored_label(egui::Color32::LIGHT_RED, message);
            }

            if let (Some(session), Some(snapshot)) = (&self.session, &snapshot) {
                ui.separator();
                ui.label(format!(
                    "{} | {} | passos: {} | PC: 0x{:016X}",
                    session.title,
                    if snapshot.running { "executando" } else { "parado" },
                    snapshot.steps,
                    snapshot.pc
                ));
                if !snapshot.report.is_empty() {
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .show(ui, |ui| {
                            for line in &snapshot.report {
                                ui.monospace(line);
                            }
                        });
                }
            }
            ui.add_space(6.0);
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            if let Some(message) = &self.error {
                ui.colored_label(egui::Color32::LIGHT_RED, message);
                return;
            }
            if self.cards.is_empty() {
                ui.label("Nenhum jogo encontrado na biblioteca.");
                return;
            }

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(16.0, 16.0);
                        for (index, card) in self.cards.iter().enumerate() {
                            let response = draw_card(ui, card, self.selected == Some(index));
                            if response.clicked() {
                                clicked = Some(index);
                            }
                            if response.double_clicked() {
                                clicked = Some(index);
                                start_requested = true;
                            }
                        }
                    });
                });
        });

        if let Some(index) = clicked {
            self.selected = Some(index);
        }

        if stop_requested {
            if let Some(session) = self.session.as_mut() {
                session.stop();
            }
        }

        if start_requested {
            if let Some(index) = self.selected {
                if let Some(mut old) = self.session.take() {
                    old.stop();
                }
                let entry = &self.cards[index].entry;
                match EmulatorSession::start(entry.title.clone(), &entry.rom_path) {
                    Ok(session) => {
                        self.session = Some(session);
                        self.start_error = None;
                    }
                    Err(message) => self.start_error = Some(message),
                }
            }
        }

        if snapshot.as_ref().is_some_and(|s| s.running) {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }
}

fn draw_card(ui: &mut egui::Ui, card: &GameCard, selected: bool) -> egui::Response {
    ui.vertical(|ui| {
        ui.set_width(CARD_WIDTH);

        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(CARD_WIDTH, COVER_HEIGHT), egui::Sense::click());
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        let painter = ui.painter();
        let (background, frame) = if selected {
            (egui::Color32::from_rgb(70, 130, 220), rect.expand(4.0))
        } else if response.hovered() {
            (egui::Color32::from_gray(70), rect)
        } else {
            (egui::Color32::from_gray(40), rect)
        };
        painter.rect_filled(frame, 6.0, background);

        match &card.cover {
            Some(texture) => {
                let size = texture.size_vec2();
                let scale = (rect.width() / size.x).min(rect.height() / size.y);
                let image_rect = egui::Rect::from_center_size(rect.center(), size * scale);
                painter.image(
                    texture.id(),
                    image_rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            }
            None => {
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "Sem capa",
                    egui::FontId::proportional(16.0),
                    egui::Color32::GRAY,
                );
            }
        }

        ui.add_space(4.0);
        ui.label(egui::RichText::new(&card.entry.title).strong());
        ui.small(format!(
            "{:?} | {:.1} MB",
            card.entry.format,
            card.entry.file_size as f64 / (1024.0 * 1024.0)
        ));

        response
    })
    .inner
}

fn load_cover(ctx: &egui::Context, path: &Path) -> Option<egui::TextureHandle> {
    let image = image::open(path).ok()?.thumbnail(360, 480).to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    let color_image = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
    Some(ctx.load_texture(
        path.display().to_string(),
        color_image,
        egui::TextureOptions::LINEAR,
    ))
}