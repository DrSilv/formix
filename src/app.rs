use crate::storage::{self, Disk, FileSystem, Partition, PartitionStyle, human_size};
use eframe::egui::{self, Color32, RichText};
use std::sync::mpsc::{Receiver, Sender, channel};

const TIB2: u64 = 2 * 1024 * 1024 * 1024 * 1024;

enum Msg {
    Log(String),
    Disks(Result<Vec<Disk>, String>),
    Done(Result<String, String>),
}

#[derive(Clone, Debug)]
enum Action {
    Reset { disk: u32, style: PartitionStyle, fs: FileSystem, label: String },
    NewPartition { disk: u32, size: Option<u64>, fs: FileSystem, label: String },
    Format { disk: u32, part: u32, fs: FileSystem, label: String },
    Delete { disk: u32, part: u32 },
    DeepClean { disk: u32 },
}

struct Confirm {
    title: String,
    text: String,
    action: Action,
}

#[derive(Clone)]
struct LogLine {
    text: String,
    kind: LogKind,
}

#[derive(Clone, Copy, PartialEq)]
enum LogKind {
    Info,
    Ok,
    Error,
}

pub struct FormixApp {
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    ctx: egui::Context,

    disks: Vec<Disk>,
    loading: bool,
    busy: Option<String>,
    selected_disk: Option<u32>,
    selected_part: Option<u32>,
    show_internal: bool,

    fs: FileSystem,
    style: PartitionStyle,
    label: String,
    new_size_gb: f64,

    confirm: Option<Confirm>,
    log: Vec<LogLine>,
}

impl FormixApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let (tx, rx) = channel();
        let mut app = Self {
            tx,
            rx,
            ctx: cc.egui_ctx.clone(),
            disks: Vec::new(),
            loading: false,
            busy: None,
            selected_disk: None,
            selected_part: None,
            show_internal: false,
            fs: FileSystem::ExFat,
            style: PartitionStyle::Mbr,
            label: String::new(),
            new_size_gb: 0.0,
            confirm: None,
            log: Vec::new(),
        };
        app.push(LogKind::Info, "Formix gestartet. Laufwerke werden gesucht …");
        app.refresh();
        app
    }

    fn push(&mut self, kind: LogKind, text: impl Into<String>) {
        self.log.push(LogLine { text: text.into(), kind });
    }

    fn refresh(&mut self) {
        if self.loading {
            return;
        }
        self.loading = true;
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Disks(storage::list_disks()));
            ctx.request_repaint();
        });
    }

    fn run(&mut self, action: Action) {
        let busy_text = match &action {
            Action::Reset { .. } => "Datenträger wird neu eingerichtet …",
            Action::NewPartition { .. } => "Partition wird angelegt …",
            Action::Format { .. } => "Partition wird formatiert …",
            Action::Delete { .. } => "Partition wird gelöscht …",
            Action::DeepClean { .. } => "Tiefenreinigung läuft …",
        };
        self.busy = Some(busy_text.into());
        self.push(LogKind::Info, format!("▶ {busy_text}"));
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let log_tx = tx.clone();
            let log_ctx = ctx.clone();
            let log = move |s: String| {
                let _ = log_tx.send(Msg::Log(s));
                log_ctx.request_repaint();
            };
            let result = match action {
                Action::Reset { disk, style, fs, label } => {
                    storage::full_reset(disk, style, fs, &label, &log).map(|_| "Fertig – der Datenträger ist einsatzbereit.".to_string())
                }
                Action::NewPartition { disk, size, fs, label } => {
                    storage::finish_new_partition(disk, size, fs, &label, &log).map(|_| "Fertig – neue Partition ist einsatzbereit.".to_string())
                }
                Action::Format { disk, part, fs, label } => {
                    storage::format_partition(disk, part, fs, &label, &log).map(|_| {
                        let _ = storage::ensure_drive_letter(disk, part);
                        "Fertig – Partition formatiert.".to_string()
                    })
                }
                Action::Delete { disk, part } => {
                    storage::delete_partition(disk, part).map(|_| "Partition gelöscht.".to_string())
                }
                Action::DeepClean { disk } => storage::diskpart_clean(disk, None, &log)
                    .map(|_| "Tiefenreinigung fertig. Jetzt mit „Komplett neu einrichten“ formatieren.".to_string()),
            };
            let _ = tx.send(Msg::Done(result));
            ctx.request_repaint();
        });
    }

    fn poll(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Log(s) => self.push(LogKind::Info, s),
                Msg::Disks(Ok(d)) => {
                    self.loading = false;
                    let first = self.disks.is_empty();
                    self.disks = d;
                    let visible: Vec<u32> = self.visible_disks().map(|d| d.number).collect();
                    if first {
                        self.push(
                            LogKind::Info,
                            format!("{} Wechseldatenträger gefunden.", visible.len()),
                        );
                    }
                    if self.selected_disk.is_none_or(|n| !self.disks.iter().any(|d| d.number == n)) {
                        let pick = visible.first().copied();
                        self.select_disk(pick);
                    }
                    if let Some(p) = self.selected_part {
                        if !self.current_disk().is_some_and(|d| d.partitions.iter().any(|x| x.partition_number == p)) {
                            self.selected_part = None;
                        }
                    }
                    self.clamp_new_size();
                }
                Msg::Disks(Err(e)) => {
                    self.loading = false;
                    self.push(LogKind::Error, format!("Laufwerke konnten nicht gelesen werden: {e}"));
                }
                Msg::Done(r) => {
                    self.busy = None;
                    match r {
                        Ok(s) => self.push(LogKind::Ok, format!("✔ {s}")),
                        Err(e) => self.push(LogKind::Error, format!("✖ Fehler: {e}")),
                    }
                    self.refresh();
                }
            }
        }
    }

    fn visible_disks(&self) -> impl Iterator<Item = &Disk> {
        let show_internal = self.show_internal;
        self.disks
            .iter()
            .filter(move |d| show_internal || (d.is_external() && !d.is_protected()))
    }

    fn current_disk(&self) -> Option<&Disk> {
        self.selected_disk
            .and_then(|n| self.disks.iter().find(|d| d.number == n))
    }

    fn select_disk(&mut self, n: Option<u32>) {
        self.selected_disk = n;
        self.selected_part = None;
        if let Some(d) = self.current_disk().cloned() {
            self.fs = FileSystem::suggested(d.size);
            self.style = if d.size > TIB2 { PartitionStyle::Gpt } else { PartitionStyle::Mbr };
            if d.partition_style == "GPT" && d.size > TIB2 {
                self.style = PartitionStyle::Gpt;
            }
            self.label.clear();
            self.new_size_gb = 0.0;
            self.clamp_new_size();
        }
    }

    fn clamp_new_size(&mut self) {
        let free = self.current_disk().map(|d| d.largest_free_extent).unwrap_or(0);
        let max = free as f64 / GIB;
        if self.new_size_gb <= 0.0 || self.new_size_gb > max {
            self.new_size_gb = max;
        }
    }
}

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

impl eframe::App for FormixApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll();
        let busy = self.busy.is_some();

        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.heading(RichText::new("Formix").strong());
                ui.label(RichText::new("USB-Sticks, SD-Karten & SSDs formatieren").weak());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let r = ui.add_enabled(!busy && !self.loading, egui::Button::new("⟳ Aktualisieren"));
                    if r.clicked() {
                        self.refresh();
                    }
                    if self.loading {
                        ui.spinner();
                    }
                    if ui
                        .checkbox(&mut self.show_internal, "Interne Laufwerke anzeigen")
                        .on_hover_text("Das Windows-Systemlaufwerk bleibt trotzdem gesperrt.")
                        .changed()
                        && !self.show_internal
                        && self.current_disk().is_some_and(|d| !(d.is_external() && !d.is_protected()))
                    {
                        let first = self.visible_disks().next().map(|d| d.number);
                        self.select_disk(first);
                    }
                });
            });
            ui.add_space(4.0);
        });

        egui::Panel::bottom("log")
            .resizable(true)
            .default_size(150.0)
            .min_size(80.0)
            .show(ui, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Protokoll").strong());
                    if let Some(b) = &self.busy {
                        ui.spinner();
                        ui.label(b);
                    }
                });
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for l in &self.log {
                            let color = match l.kind {
                                LogKind::Info => ui.visuals().text_color(),
                                LogKind::Ok => Color32::from_rgb(60, 170, 90),
                                LogKind::Error => Color32::from_rgb(220, 70, 60),
                            };
                            ui.label(RichText::new(&l.text).color(color).monospace());
                        }
                    });
            });

        egui::Panel::left("disks")
            .resizable(false)
            .exact_size(260.0)
            .show(ui, |ui| {
                ui.add_space(6.0);
                ui.label(RichText::new("Datenträger").strong());
                ui.add_space(4.0);
                let disks: Vec<Disk> = self.visible_disks().cloned().collect();
                if disks.is_empty() && !self.loading {
                    ui.label(RichText::new("Kein Wechseldatenträger gefunden.\nStick oder SD-Karte einstecken und „Aktualisieren“ klicken.").weak());
                }
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for d in &disks {
                        let selected = self.selected_disk == Some(d.number);
                        let mut text = format!("{}\n", d.name.trim());
                        let size = if d.has_media() { human_size(d.size) } else { "kein Medium".into() };
                        text.push_str(&format!("{size} · {} · Datenträger {}", d.bus_type, d.number));
                        if d.is_protected() {
                            text.push_str("\n🔒 Windows-System");
                        }
                        let r = ui.add_enabled(
                            !busy,
                            egui::Button::selectable(selected, text).min_size(egui::vec2(ui.available_width(), 44.0)),
                        );
                        if r.clicked() && !selected {
                            self.select_disk(Some(d.number));
                        }
                        ui.add_space(2.0);
                    }
                });
            });

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                self.details(ui, busy);
            });
        });

        self.confirm_dialog(ui);
    }
}

impl FormixApp {
    fn details(&mut self, ui: &mut egui::Ui, busy: bool) {
        let Some(disk) = self.current_disk().cloned() else {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("Links einen Datenträger auswählen.").size(16.0).weak());
            });
            return;
        };

        ui.add_space(6.0);
        ui.heading(disk.name.trim());
        ui.horizontal_wrapped(|ui| {
            ui.label(format!(
                "{} · {} · Partitionstabelle: {} · Datenträger {}",
                if disk.has_media() { human_size(disk.size) } else { "kein Medium".into() },
                disk.bus_type,
                if disk.partition_style == "RAW" { "keine".to_string() } else { disk.partition_style.clone() },
                disk.number
            ));
            if disk.is_read_only {
                badge(ui, "schreibgeschützt", Color32::from_rgb(200, 120, 30));
            }
            if disk.is_offline {
                badge(ui, "offline", Color32::from_rgb(200, 120, 30));
            }
        });

        if disk.is_protected() {
            ui.add_space(12.0);
            ui.colored_label(
                Color32::from_rgb(220, 70, 60),
                "🔒 Das ist das Laufwerk, auf dem Windows läuft. Formix verändert es nicht.",
            );
            ui.add_space(8.0);
            self.partition_view(ui, &disk, false);
            return;
        }
        if !disk.has_media() {
            ui.add_space(12.0);
            ui.label("Im Kartenleser steckt keine Karte. Karte einlegen und „Aktualisieren“ klicken.");
            return;
        }
        if !disk.is_external() {
            ui.add_space(6.0);
            ui.colored_label(
                Color32::from_rgb(200, 120, 30),
                "⚠ Internes Laufwerk. Bitte doppelt prüfen, ob es das richtige ist.",
            );
        }

        ui.add_space(10.0);
        self.partition_view(ui, &disk, !busy);

        ui.add_space(14.0);
        section(ui, "Einstellungen", |ui| {
            egui::Grid::new("settings").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
                ui.label("Dateisystem");
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        for fs in FileSystem::ALL {
                            ui.radio_value(&mut self.fs, fs, fs.ps_name());
                        }
                    });
                    ui.label(RichText::new(self.fs.hint()).weak().small());
                    if self.fs == FileSystem::Fat32 && disk.size > storage::FAT32_WINDOWS_LIMIT {
                        ui.label(
                            RichText::new("Über 32 GB: Windows verweigert das, Formix schreibt FAT32 selbst.")
                                .small()
                                .color(Color32::from_rgb(60, 140, 200)),
                        );
                    }
                });
                ui.end_row();

                ui.label("Bezeichnung");
                ui.add(
                    egui::TextEdit::singleline(&mut self.label)
                        .hint_text("optional, z. B. USB-STICK")
                        .char_limit(if self.fs == FileSystem::Ntfs { 32 } else { 11 })
                        .desired_width(220.0),
                );
                ui.end_row();

                ui.label("Partitionstabelle");
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.add_enabled_ui(disk.size <= TIB2, |ui| {
                            ui.radio_value(&mut self.style, PartitionStyle::Mbr, "MBR");
                        });
                        ui.radio_value(&mut self.style, PartitionStyle::Gpt, "GPT");
                    });
                    ui.label(
                        RichText::new("MBR: maximal kompatibel (Auto, TV, Kamera). GPT: modern, nötig über 2 TB.")
                            .weak()
                            .small(),
                    );
                });
                ui.end_row();
            });
        });

        ui.add_space(10.0);
        section(ui, "Komplett neu einrichten", |ui| {
            ui.label("Löscht alles auf dem Datenträger und legt eine einzige Partition über die volle Größe an. Das hilft auch bei Sticks und Karten, die Windows nicht mehr formatieren will.");
            ui.add_space(6.0);
            let btn = egui::Button::new(
                RichText::new(format!("Alles löschen & als {} formatieren", self.fs.ps_name())).strong(),
            )
            .fill(Color32::from_rgb(180, 60, 50));
            if ui.add_enabled(!busy, btn).clicked() {
                self.confirm = Some(Confirm {
                    title: "Alle Daten löschen?".into(),
                    text: format!(
                        "Alle Daten auf „{}“ ({}) werden unwiderruflich gelöscht.\n\nNeu: {} · {}{}",
                        disk.name.trim(),
                        human_size(disk.size),
                        self.style.ps_name(),
                        self.fs.ps_name(),
                        if self.label.trim().is_empty() { String::new() } else { format!(" · „{}“", self.label.trim()) }
                    ),
                    action: Action::Reset {
                        disk: disk.number,
                        style: self.style,
                        fs: self.fs,
                        label: self.label.trim().to_string(),
                    },
                });
            }
        });

        // Ausgewählte Partition
        if let Some(p) = self
            .selected_part
            .and_then(|n| disk.partitions.iter().find(|p| p.partition_number == n))
            .cloned()
        {
            ui.add_space(10.0);
            section(ui, &format!("Partition {}", partition_title(&p)), |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!busy, egui::Button::new(format!("Als {} formatieren", self.fs.ps_name())))
                        .clicked()
                    {
                        self.confirm = Some(Confirm {
                            title: "Partition formatieren?".into(),
                            text: format!(
                                "Alle Daten auf Partition {} ({}) werden gelöscht.\n\nNeu: {}",
                                partition_title(&p),
                                human_size(p.size),
                                self.fs.ps_name()
                            ),
                            action: Action::Format {
                                disk: disk.number,
                                part: p.partition_number,
                                fs: self.fs,
                                label: self.label.trim().to_string(),
                            },
                        });
                    }
                    if ui.add_enabled(!busy, egui::Button::new("Partition löschen")).clicked() {
                        self.confirm = Some(Confirm {
                            title: "Partition löschen?".into(),
                            text: format!(
                                "Partition {} ({}) wird mit allen Daten gelöscht.",
                                partition_title(&p),
                                human_size(p.size)
                            ),
                            action: Action::Delete { disk: disk.number, part: p.partition_number },
                        });
                    }
                });
            });
        }

        // Freier Bereich
        if disk.partition_style != "RAW" && disk.largest_free_extent >= 16 * 1024 * 1024 {
            ui.add_space(10.0);
            let free_gb = disk.largest_free_extent as f64 / GIB;
            section(ui, &format!("Neue Partition im freien Bereich ({})", human_size(disk.largest_free_extent)), |ui| {
                ui.horizontal(|ui| {
                    ui.label("Größe");
                    ui.add(
                        egui::Slider::new(&mut self.new_size_gb, 0.01..=free_gb)
                            .suffix(" GB")
                            .max_decimals(2),
                    );
                });
                ui.add_space(4.0);
                let btn = egui::Button::new(format!("Partition anlegen ({})", self.fs.ps_name()));
                if ui.add_enabled(!busy, btn).clicked() {
                    let size = if self.new_size_gb >= free_gb - 0.005 {
                        None
                    } else {
                        Some(((self.new_size_gb * GIB) as u64 / (1024 * 1024)) * 1024 * 1024)
                    };
                    self.run(Action::NewPartition {
                        disk: disk.number,
                        size,
                        fs: self.fs,
                        label: self.label.trim().to_string(),
                    });
                }
            });
        }

        ui.add_space(10.0);
        egui::CollapsingHeader::new("Problemfall: Datenträger lässt sich gar nicht formatieren")
            .id_salt("deep")
            .show(ui, |ui| {
                ui.label("Entfernt mit diskpart das Schreibschutz-Flag, schaltet den Datenträger online und löscht die Partitionstabelle komplett („clean“). Danach mit „Komplett neu einrichten“ formatieren.");
                ui.label(RichText::new("Hilft nicht bei Karten mit mechanischem Schreibschutz-Schieber oder bei defekten Speichern.").weak().small());
                ui.add_space(4.0);
                if ui.add_enabled(!busy, egui::Button::new("Tiefenreinigung starten")).clicked() {
                    self.confirm = Some(Confirm {
                        title: "Tiefenreinigung?".into(),
                        text: format!(
                            "Die Partitionstabelle von „{}“ ({}) wird komplett gelöscht. Alle Daten sind danach weg.",
                            disk.name.trim(),
                            human_size(disk.size)
                        ),
                        action: Action::DeepClean { disk: disk.number },
                    });
                }
            });
        ui.add_space(10.0);
    }

    /// Balken mit Partitionen und freien Bereichen, darunter die Tabelle.
    fn partition_view(&mut self, ui: &mut egui::Ui, disk: &Disk, interactive: bool) {
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 46.0), egui::Sense::hover());
        let painter = ui.painter_at(rect);
        let visuals = ui.visuals().clone();
        painter.rect_filled(rect, 6.0, visuals.extreme_bg_color);

        let total = disk.size.max(1) as f64;
        const PALETTE: [Color32; 5] = [
            Color32::from_rgb(66, 133, 244),
            Color32::from_rgb(52, 168, 140),
            Color32::from_rgb(155, 100, 220),
            Color32::from_rgb(230, 140, 50),
            Color32::from_rgb(200, 80, 120),
        ];
        let mut clicked = None;
        for (i, p) in disk.partitions.iter().enumerate() {
            let x0 = rect.left() + (p.offset as f64 / total * rect.width() as f64) as f32;
            let w = ((p.size as f64 / total * rect.width() as f64) as f32).max(4.0);
            let r = egui::Rect::from_min_size(egui::pos2(x0, rect.top()), egui::vec2(w, rect.height()))
                .shrink2(egui::vec2(1.0, 3.0));
            let selected = self.selected_part == Some(p.partition_number);
            let mut color = PALETTE[i % PALETTE.len()];
            if !selected && self.selected_part.is_some() {
                color = color.gamma_multiply(0.55);
            }
            painter.rect_filled(r, 4.0, color);
            if selected {
                painter.rect_stroke(r, 4.0, egui::Stroke::new(2.0, visuals.strong_text_color()), egui::StrokeKind::Inside);
            }
            if r.width() > 60.0 {
                painter.with_clip_rect(r).text(
                    r.center(),
                    egui::Align2::CENTER_CENTER,
                    format!("{}\n{}", short_title(p), human_size(p.size)),
                    egui::FontId::proportional(12.0),
                    Color32::WHITE,
                );
            }
            let resp = ui.interact(r, ui.scope_id().with(("part", p.partition_number)), egui::Sense::click());
            if interactive && resp.clicked() {
                clicked = Some(p.partition_number);
            }
            resp.on_hover_text(format!("{}\n{}", partition_title(p), human_size(p.size)));
        }
        if disk.partitions.is_empty() {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                if disk.partition_style == "RAW" { "nicht initialisiert" } else { "nicht zugeordnet" },
                egui::FontId::proportional(13.0),
                visuals.weak_text_color(),
            );
        }

        if !disk.partitions.is_empty() {
            ui.add_space(8.0);
            egui::Grid::new(("parts", disk.number))
                .striped(true)
                .num_columns(6)
                .spacing([18.0, 4.0])
                .show(ui, |ui| {
                    for h in ["Nr.", "Laufwerk", "Bezeichnung", "Dateisystem", "Größe", "Belegt"] {
                        ui.label(RichText::new(h).strong());
                    }
                    ui.end_row();
                    for p in &disk.partitions {
                        let selected = self.selected_part == Some(p.partition_number);
                        let r = ui.add_enabled(interactive, egui::Button::selectable(selected, p.partition_number.to_string()));
                        if r.clicked() {
                            clicked = Some(p.partition_number);
                        }
                        ui.label(if p.drive_letter.is_empty() { "–".into() } else { format!("{}:", p.drive_letter) });
                        ui.label(if p.label.is_empty() { p.kind.clone() } else { p.label.clone() });
                        ui.label(if p.file_system.is_empty() { "–".into() } else { p.file_system.clone() });
                        ui.label(human_size(p.size));
                        ui.label(if p.file_system.is_empty() {
                            "–".into()
                        } else {
                            human_size(p.size.saturating_sub(p.size_remaining))
                        });
                        ui.end_row();
                    }
                });
            if interactive && self.selected_part.is_none() {
                ui.label(RichText::new("Tipp: Partition anklicken, um sie einzeln zu formatieren oder zu löschen.").weak().small());
            }
        }
        if let Some(n) = clicked {
            self.selected_part = if self.selected_part == Some(n) { None } else { Some(n) };
        }
    }

    fn confirm_dialog(&mut self, ui: &mut egui::Ui) {
        let Some(c) = &self.confirm else { return };
        let mut decision = None;
        let resp = egui::Modal::new(egui::Id::unique("formix-confirm")).show(ui.ctx(), |ui| {
            ui.set_max_width(420.0);
            ui.heading(&c.title);
            ui.add_space(8.0);
            ui.label(&c.text);
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                let yes = egui::Button::new(RichText::new("Ja, ausführen").strong().color(Color32::WHITE))
                    .fill(Color32::from_rgb(180, 60, 50));
                if ui.add(yes).clicked() {
                    decision = Some(true);
                }
                if ui.button("Abbrechen").clicked() {
                    decision = Some(false);
                }
            });
        });
        if resp.should_close() && decision.is_none() {
            decision = Some(false);
        }
        match decision {
            Some(true) => {
                let action = self.confirm.take().unwrap().action;
                self.selected_part = None;
                self.run(action);
            }
            Some(false) => self.confirm = None,
            None => {}
        }
    }
}

fn section(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::group(ui.style()).inner_margin(10.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).strong().size(15.0));
        ui.add_space(6.0);
        add(ui);
    });
}

fn badge(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color)
        .corner_radius(4.0)
        .inner_margin(egui::Margin::symmetric(6, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(text).small().color(Color32::WHITE));
        });
}

fn short_title(p: &Partition) -> String {
    if !p.drive_letter.is_empty() {
        format!("{}:", p.drive_letter)
    } else if !p.file_system.is_empty() {
        p.file_system.clone()
    } else {
        p.kind.clone()
    }
}

fn partition_title(p: &Partition) -> String {
    let mut s = format!("{}", p.partition_number);
    if !p.drive_letter.is_empty() {
        s.push_str(&format!(" ({}:)", p.drive_letter));
    }
    if !p.label.is_empty() {
        s.push_str(&format!(" „{}“", p.label));
    }
    s
}
