//! The desktop window.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Button, CentralPanel, Color32, ComboBox, Frame, Key, KeyboardShortcut, Layout,
    Margin, Modal, Modifiers, Panel, PopupCloseBehavior, RichText, ScrollArea, TextEdit, Ui,
};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use waypack::project::{Chat, FileBody, Message, Project, Role, list_projects};
use waypack::provider::{self, Outcome};
use waypack::secrets::{self, KeySource};
use waypack::settings::{Accent, Appearance, Protocol, Provider, Settings, ThemeChoice};
use waypack::{bundle, prompt};

use crate::theme;

const AUTOSAVE_AFTER: Duration = Duration::from_millis(800);

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Chat,
    Context,
}

enum Dialog {
    NewProject(String),
    DeleteChat(String),
    RemoveFile(String),
    RemoveProvider(String),
}

struct Banner {
    text: String,
    is_error: bool,
}

/// What background threads report back to the window.
enum Event {
    Text(u64, String),
    Finished(u64, Result<Outcome, String>),
    Models(String, Result<Vec<String>, String>),
}

/// The reply being written right now.
struct Job {
    id: u64,
    chat_id: String,
    provider: String,
    model: String,
    text: String,
    stop: Arc<AtomicBool>,
}

pub struct App {
    settings: Settings,
    settings_path: PathBuf,
    projects: Vec<(String, PathBuf)>,
    project: Option<Project>,
    chat_id: Option<String>,
    tab: Tab,
    draft: String,
    job: Option<Job>,
    next_job: u64,
    events: (Sender<Event>, Receiver<Event>),
    markdown: CommonMarkCache,
    banner: Option<Banner>,
    dialog: Option<Dialog>,
    /// Set while instructions, notes or details have unsaved edits.
    edited_at: Option<Instant>,
    /// Size of the system prompt, kept because building it every frame is slow.
    context_tokens: usize,
    keys: HashMap<String, KeySource>,
    key_inputs: HashMap<String, String>,
    loading_models: HashSet<String>,
    settings_open: bool,
    include_chats: bool,
}

impl App {
    pub fn new(ctx: &egui::Context) -> Self {
        ctx.all_styles_mut(|style| {
            style.spacing.item_spacing = egui::vec2(8.0, 8.0);
            style.spacing.button_padding = egui::vec2(10.0, 5.0);
            for font in style.text_styles.values_mut() {
                font.size *= 1.1;
            }
        });
        let settings_path = Settings::default_path();
        let (settings, banner) = match Settings::load(&settings_path) {
            Ok(settings) => (settings, None),
            Err(e) => {
                // Keep the unreadable file: saving would otherwise replace it.
                let _ = std::fs::copy(&settings_path, settings_path.with_extension("json.bad"));
                let text = format!("Settings were reset. A copy was kept next to them. {e}");
                let banner = Banner {
                    text,
                    is_error: true,
                };
                (Settings::default(), Some(banner))
            }
        };
        let mut app = Self {
            settings,
            settings_path,
            projects: Vec::new(),
            project: None,
            chat_id: None,
            tab: Tab::Chat,
            draft: String::new(),
            job: None,
            next_job: 0,
            events: channel(),
            markdown: CommonMarkCache::default(),
            banner,
            dialog: None,
            edited_at: None,
            context_tokens: 0,
            keys: HashMap::new(),
            key_inputs: HashMap::new(),
            loading_models: HashSet::new(),
            settings_open: false,
            include_chats: true,
        };
        theme::apply(ctx, &app.settings.appearance);
        app.refresh_keys();
        app.refresh_projects();
        let last = app.settings.last_project.clone();
        if let Some(root) = last.filter(|root| root.is_dir()) {
            app.open_project(&root);
        }
        app
    }

    // ---- state changes ----

    fn info(&mut self, text: impl Into<String>) {
        self.banner = Some(Banner {
            text: text.into(),
            is_error: false,
        });
    }

    fn error(&mut self, text: impl ToString) {
        self.banner = Some(Banner {
            text: text.to_string(),
            is_error: true,
        });
    }

    fn check<T>(&mut self, result: Result<T, impl ToString>) -> Option<T> {
        result.map_err(|e| self.error(e)).ok()
    }

    fn save_settings(&mut self) {
        let result = self.settings.save(&self.settings_path);
        self.check(result);
    }

    fn refresh_keys(&mut self) {
        self.keys = self
            .settings
            .providers
            .iter()
            .map(|p| (p.id.clone(), secrets::find(p).0))
            .collect();
    }

    fn refresh_projects(&mut self) {
        self.projects = list_projects(&self.settings.projects_dir);
        if let Some(project) = &self.project
            && !self.projects.iter().any(|(_, root)| *root == project.root)
        {
            let entry = (project.meta.name.clone(), project.root.clone());
            self.projects.push(entry);
        }
    }

    /// The project's name, with its folder when another project shares the name.
    fn project_label(&self, name: &str, root: &Path) -> String {
        let shared = self.projects.iter().any(|(n, r)| n == name && r != root);
        match root.file_name().filter(|_| shared) {
            Some(folder) => format!("{name} [{}]", folder.to_string_lossy()),
            None => name.to_owned(),
        }
    }

    fn context_changed(&mut self) {
        if let Some(project) = &self.project {
            let chars = prompt::system_prompt(project).chars().count();
            self.context_tokens = prompt::estimate_tokens(chars);
        }
    }

    /// Saves pending edits. Returns false, and keeps them, if that failed.
    fn save_context(&mut self) -> bool {
        if self.edited_at.is_none() {
            return true;
        }
        let Some(project) = &self.project else {
            return true;
        };
        let result = project.save_context();
        let saved = self.check(result).is_some();
        if saved {
            self.edited_at = None;
            self.context_changed();
            self.refresh_projects();
        } else {
            // Try again later instead of on every frame.
            self.edited_at = Some(Instant::now() + Duration::from_secs(5));
        }
        saved
    }

    fn open_project(&mut self, root: &Path) {
        if self.job.is_some() || !self.save_context() {
            return;
        }
        let opened = Project::open(root);
        let Some(project) = self.check(opened) else {
            return;
        };
        if !project.warnings.is_empty() {
            self.error(project.warnings.join("\n"));
        }
        self.chat_id = project.chats.first().map(|c| c.id.clone());
        self.tab = if project.chats.is_empty() {
            Tab::Context
        } else {
            Tab::Chat
        };
        self.settings.last_project = Some(project.root.clone());
        self.project = Some(project);
        self.draft.clear();
        self.context_changed();
        self.refresh_projects();
        self.save_settings();
    }

    fn create_project(&mut self, name: &str) {
        let created = Project::create(&self.settings.projects_dir, name);
        if let Some(project) = self.check(created) {
            self.open_project(&project.root);
        }
    }

    fn import(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Import a project")
            .add_filter("Waypack project", &["zip"])
            .pick_file()
        else {
            return;
        };
        let imported = bundle::import(&path, &self.settings.projects_dir);
        if let Some(root) = self.check(imported) {
            self.banner = None;
            self.open_project(&root);
            if self.banner.is_none() {
                self.info("Project imported.");
            }
        }
    }

    fn export(&mut self) {
        if !self.save_context() {
            return;
        }
        let Some(project) = &self.project else { return };
        let name = waypack::project::portable_name(&project.meta.name);
        let Some(path) = rfd::FileDialog::new()
            .set_title("Export this project")
            .add_filter("Waypack project", &["zip"])
            .set_file_name(format!("{name}.waypack.zip"))
            .save_file()
        else {
            return;
        };
        let result = bundle::export(project, &path, self.include_chats);
        if self.check(result).is_some() {
            self.info(format!("Exported to {}", path.display()));
        }
    }

    fn add_files(&mut self, paths: Vec<PathBuf>) {
        let Some(project) = &mut self.project else {
            return;
        };
        let mut problems = Vec::new();
        for path in &paths {
            if let Err(e) = project.add_file(path) {
                problems.push(format!("Could not add {}: {e}", path.display()));
            }
        }
        self.context_changed();
        if !problems.is_empty() {
            self.error(problems.join("\n"));
        }
    }

    /// Adds the draft to the chat and asks the chosen provider for a reply.
    fn send_draft(&mut self, ctx: &egui::Context) {
        let text = self.draft.trim().to_owned();
        if text.is_empty() || self.job.is_some() || !self.save_context() {
            return;
        }
        let Some(project) = &mut self.project else {
            return;
        };
        let id = match &self.chat_id {
            Some(id) => id.clone(),
            None => project.new_chat().id.clone(),
        };
        let Some(chat) = project.chat_mut(&id) else {
            return;
        };
        if chat.messages.is_empty() {
            chat.title = Chat::title_from(&text);
        }
        chat.messages.push(Message::user(text));
        let result = project.save_chat(&id);
        self.chat_id = Some(id);
        if self.check(result).is_some() {
            self.draft.clear();
            self.request_reply(ctx);
        } else if let Some(chat) = self.current_chat_mut() {
            chat.messages.pop();
        }
    }

    fn current_chat_mut(&mut self) -> Option<&mut Chat> {
        let id = self.chat_id.clone()?;
        self.project.as_mut()?.chat_mut(&id)
    }

    fn request_reply(&mut self, ctx: &egui::Context) {
        let (Some(project), Some(chat_id)) = (&self.project, &self.chat_id) else {
            return;
        };
        let Some(chat) = project.chat(chat_id) else {
            return;
        };
        let provider = self.settings.current().clone();
        let system = prompt::system_prompt(project);
        let messages = chat.messages.clone();
        let stop = Arc::new(AtomicBool::new(false));
        self.next_job += 1;
        let id = self.next_job;
        self.job = Some(Job {
            id,
            chat_id: chat_id.clone(),
            provider: provider.name.clone(),
            model: provider.model.trim().to_owned(),
            text: String::new(),
            stop: stop.clone(),
        });
        self.banner = None;

        let (events, ctx) = (self.events.0.clone(), ctx.clone());
        thread::spawn(move || {
            let (_, key) = secrets::find(&provider);
            let result = provider::stream_chat(
                &provider,
                key.as_deref(),
                &system,
                &messages,
                &stop,
                |text| {
                    let _ = events.send(Event::Text(id, text.to_owned()));
                    ctx.request_repaint();
                },
            );
            let _ = events.send(Event::Finished(id, result));
            ctx.request_repaint();
        });
    }

    /// Stores the reply. Text that arrived before a failure is kept and marked.
    fn finish_reply(&mut self, result: Result<Outcome, String>) {
        let (Some(job), Some(project)) = (self.job.take(), &mut self.project) else {
            return;
        };
        let notice = match &result {
            Ok(Outcome::Complete) if job.text.is_empty() => {
                Some("The model sent an empty reply.".to_owned())
            }
            Ok(Outcome::Complete) => None,
            Ok(Outcome::Incomplete(reason)) | Err(reason) => Some(reason.clone()),
        };
        if job.text.trim().is_empty() {
            if let Some(notice) = notice.filter(|_| !job.stop.load(Ordering::Relaxed)) {
                self.error(notice);
            }
            return;
        }
        if let Some(chat) = project.chat_mut(&job.chat_id) {
            chat.messages.push(Message {
                notice,
                ..Message::assistant(job.text, &job.provider, &job.model)
            });
        }
        let saved = project.save_chat(&job.chat_id);
        self.check(saved);
    }

    fn stop_reply(&mut self) {
        if let Some(job) = &self.job {
            // The thread may be waiting for data, so finish here right away.
            job.stop.store(true, Ordering::Relaxed);
            self.finish_reply(Ok(Outcome::Incomplete("Stopped.".to_owned())));
        }
    }

    fn fetch_models(&mut self, provider: &Provider, ctx: &egui::Context) {
        if !self.loading_models.insert(provider.id.clone()) {
            return;
        }
        let (events, ctx, provider) = (self.events.0.clone(), ctx.clone(), provider.clone());
        thread::spawn(move || {
            let (_, key) = secrets::find(&provider);
            let result = provider::list_models(&provider, key.as_deref());
            let _ = events.send(Event::Models(provider.id, result));
            ctx.request_repaint();
        });
    }

    fn handle_events(&mut self) {
        while let Ok(event) = self.events.1.try_recv() {
            match event {
                Event::Text(id, text) => {
                    if let Some(job) = self.job.as_mut().filter(|j| j.id == id) {
                        job.text.push_str(&text);
                    }
                }
                Event::Finished(id, result) => {
                    if self.job.as_ref().is_some_and(|j| j.id == id) {
                        self.finish_reply(result);
                    }
                }
                Event::Models(id, result) => {
                    self.loading_models.remove(&id);
                    if let Some(models) = self.check(result)
                        && let Some(p) = self.settings.providers.iter_mut().find(|p| p.id == id)
                    {
                        p.models = models;
                        self.save_settings();
                    }
                }
            }
        }
    }

    // ---- drawing ----

    fn sidebar(&mut self, ui: &mut Ui) {
        let busy = self.job.is_some();
        ui.add_space(4.0);
        ui.heading("Waypack");

        let mut open = None;
        let current = self.project.as_ref().map(|p| p.root.clone());
        let name = self
            .project
            .as_ref()
            .map_or("Choose a project".to_owned(), |p| {
                self.project_label(&p.meta.name, &p.root)
            });
        ui.add_enabled_ui(!busy, |ui| {
            ComboBox::from_id_salt("project")
                .width(ui.available_width())
                .selected_text(name)
                .truncate()
                .show_ui(ui, |ui| {
                    for (name, root) in &self.projects {
                        let selected = current.as_ref() == Some(root);
                        let label = self.project_label(name, root);
                        if ui.selectable_label(selected, label).clicked() && !selected {
                            open = Some(root.clone());
                        }
                    }
                });
            ui.horizontal(|ui| {
                if ui.button("New").clicked() {
                    self.dialog = Some(Dialog::NewProject(String::new()));
                }
                if ui.button("Import…").clicked() {
                    self.import();
                }
            });
        });
        if let Some(root) = open {
            self.open_project(&root);
        }

        Panel::bottom("sidebar_bottom")
            .show_separator_line(false)
            .frame(Frame::new().inner_margin(Margin::symmetric(0, 6)))
            .show(ui, |ui| {
                if ui.button("Settings").clicked() {
                    self.refresh_keys();
                    self.settings_open = true;
                }
            });

        if self.project.is_none() {
            return;
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.strong("Chats");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("+ New chat").clicked() {
                    self.chat_id = None;
                    self.tab = Tab::Chat;
                }
            });
        });
        let mut select = None;
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let chats = self.project.iter().flat_map(|p| &p.chats);
                for chat in chats {
                    let selected =
                        self.tab == Tab::Chat && self.chat_id.as_deref() == Some(&chat.id);
                    let label = Button::selectable(selected, &chat.title).truncate();
                    let size = egui::vec2(ui.available_width(), 0.0);
                    let response = ui.add(label.min_size(size));
                    if response.clicked() {
                        select = Some(chat.id.clone());
                    }
                    response.context_menu(|ui| {
                        if ui.add_enabled(!busy, Button::new("Delete chat…")).clicked() {
                            self.dialog = Some(Dialog::DeleteChat(chat.id.clone()));
                        }
                    });
                }
            });
        if let Some(id) = select {
            self.chat_id = Some(id);
            self.tab = Tab::Chat;
        }
    }

    fn top_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.tab, Tab::Chat, "Chat");
            ui.selectable_value(&mut self.tab, Tab::Context, "Project context");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.menu_button("Take it with you", |ui| self.export_menu(ui));
                ui.weak(format!(
                    "Context: about {} tokens",
                    thousands(self.context_tokens)
                ))
                .on_hover_text("Sent with every message. This is an estimate.");
            });
        });
    }

    fn export_menu(&mut self, ui: &mut Ui) {
        ui.set_min_width(260.0);
        if ui
            .button("Copy as a prompt")
            .on_hover_text("Paste it into ChatGPT, Grok, DeepSeek or any other chat website")
            .clicked()
        {
            self.copy_prompt(ui.ctx(), false);
        }
        let has_chat = self.chat_id.is_some();
        if ui
            .add_enabled(has_chat, Button::new("Copy as a prompt with this chat"))
            .clicked()
        {
            self.copy_prompt(ui.ctx(), true);
        }
        ui.separator();
        if ui.button("Export as a zip…").clicked() {
            ui.close();
            self.export();
        }
        ui.checkbox(&mut self.include_chats, "Include chats in the zip");
        ui.separator();
        if ui.button("Open the project folder").clicked()
            && let Some(project) = &self.project
        {
            let result = open::that_detached(&project.root);
            self.check(result);
        }
    }

    fn copy_prompt(&mut self, ctx: &egui::Context, with_chat: bool) {
        let Some(project) = &self.project else { return };
        let chat = self
            .chat_id
            .as_ref()
            .filter(|_| with_chat)
            .and_then(|id| project.chat(id));
        let text = prompt::paste_prompt(project, chat);
        let tokens = prompt::estimate_tokens(text.chars().count());
        ctx.copy_text(text);
        self.info(format!(
            "Copied about {} tokens. Paste it into a new chat on any AI website.",
            thousands(tokens)
        ));
    }

    fn show_banner(&mut self, ui: &mut Ui) {
        let Some(banner) = &self.banner else { return };
        let color = if banner.is_error {
            ui.visuals().error_fg_color
        } else {
            ui.visuals().text_color()
        };
        let mut close = false;
        Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = ui.button("Dismiss").clicked();
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(&banner.text).color(color)).wrap());
                    });
                });
            });
        });
        if close {
            self.banner = None;
        }
    }

    fn context_tab(&mut self, ui: &mut Ui) {
        let Some(project) = &mut self.project else {
            return;
        };
        let mut edited = false;
        let mut files_changed = false;
        let mut add = false;
        let mut remove = None;
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut field = |ui: &mut Ui, title: &str, hint: &str, text: &mut String, rows| {
                    ui.strong(title);
                    let edit = if rows == 1 {
                        TextEdit::singleline(text)
                    } else {
                        TextEdit::multiline(text)
                    };
                    edited |= ui
                        .add(
                            edit.hint_text(hint)
                                .desired_rows(rows)
                                .desired_width(f32::INFINITY),
                        )
                        .changed();
                    ui.add_space(6.0);
                };
                field(ui, "Name", "Project name", &mut project.meta.name, 1);
                field(
                    ui,
                    "Description",
                    "One line about the goal",
                    &mut project.meta.description,
                    1,
                );
                field(
                    ui,
                    "Instructions",
                    "How the model should work: role, tone, rules, preferences",
                    &mut project.instructions,
                    8,
                );
                field(
                    ui,
                    "Notes",
                    "Facts and decisions to remember across chats and providers",
                    &mut project.notes,
                    8,
                );

                ui.horizontal(|ui| {
                    ui.strong("Files");
                    add = ui.button("Add files…").clicked();
                    files_changed = ui
                        .button("Reload")
                        .on_hover_text("Read the files again after changing them elsewhere")
                        .clicked();
                });
                if project.files.is_empty() {
                    ui.weak("Drop text files here, such as notes, code, CSV or Markdown.");
                }
                for file in &project.files {
                    ui.horizontal(|ui| {
                        let excluded = &mut project.meta.excluded_files;
                        match &file.body {
                            FileBody::Text(text) => {
                                let mut included = !excluded.contains(&file.name);
                                if ui.checkbox(&mut included, &file.name).changed() {
                                    if included {
                                        excluded.remove(&file.name);
                                    } else {
                                        excluded.insert(file.name.clone());
                                    }
                                    edited = true;
                                }
                                let tokens = prompt::estimate_tokens(text.chars().count());
                                ui.weak(format!("about {} tokens", thousands(tokens)));
                            }
                            FileBody::NotSent(reason) => {
                                ui.add_enabled(false, egui::Checkbox::new(&mut false, &file.name));
                                ui.weak(format!("kept, but not sent ({reason})"));
                            }
                        }
                        if ui.small_button("Remove").clicked() {
                            remove = Some(file.name.clone());
                        }
                    });
                }
                ui.add_space(12.0);
            });
        if files_changed {
            let result = project.refresh_files();
            self.check(result);
            self.context_changed();
        }
        if edited {
            self.edited_at = Some(Instant::now());
        }
        if let Some(name) = remove {
            self.dialog = Some(Dialog::RemoveFile(name));
        }
        if add && let Some(paths) = rfd::FileDialog::new().pick_files() {
            self.add_files(paths);
        }
    }

    fn chat_tab(&mut self, ui: &mut Ui) {
        Panel::bottom("composer")
            .show_separator_line(false)
            .frame(Frame::new().inner_margin(Margin {
                top: 8,
                ..Margin::ZERO
            }))
            .show(ui, |ui| self.composer(ui));

        let mut retry = false;
        let chat = self
            .chat_id
            .as_ref()
            .and_then(|id| self.project.as_ref()?.chat(id));
        let job = self
            .job
            .as_ref()
            .filter(|j| Some(&j.chat_id) == self.chat_id.as_ref());
        ScrollArea::vertical()
            .id_salt(&self.chat_id)
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                let messages = chat.map_or(&[][..], |c| &c.messages);
                if messages.is_empty() {
                    ui.add_space(24.0);
                    ui.vertical_centered(|ui| {
                        ui.heading("What are you working on?");
                        ui.weak(
                            "The model gets your project context with every message. \
                             You can switch provider at any point in a chat.",
                        );
                    });
                }
                for (index, message) in messages.iter().enumerate() {
                    ui.push_id(index, |ui| show_message(ui, &mut self.markdown, message));
                }
                if let Some(job) = job {
                    let label = format!("{} · {}", job.provider, job.model);
                    ui.weak(label);
                    CommonMarkViewer::new().show(ui, &mut self.markdown, &job.text);
                    ui.spinner();
                } else if messages.last().is_some_and(|m| m.role == Role::User) {
                    ui.horizontal(|ui| {
                        ui.weak("No reply yet.");
                        retry = ui.button("Ask again").clicked();
                    });
                }
            });
        if retry && self.job.is_none() {
            self.request_reply(ui.ctx());
        }
    }

    fn composer(&mut self, ui: &mut Ui) {
        let newline = KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter);
        let edit = TextEdit::multiline(&mut self.draft)
            .hint_text("Message (Enter to send, Shift+Enter for a new line)")
            .return_key(newline)
            .desired_rows(3)
            .desired_width(f32::INFINITY);
        let response = ScrollArea::vertical()
            .id_salt("draft")
            .max_height(180.0)
            .show(ui, |ui| ui.add(edit))
            .inner;
        let mut send = response.has_focus()
            && ui.input(|i| i.key_pressed(Key::Enter) && i.modifiers.is_none());

        ui.horizontal(|ui| {
            self.model_picker(ui);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.job.is_some() {
                    if ui.button("Stop").clicked() {
                        self.stop_reply();
                    }
                } else {
                    let ready = !self.draft.trim().is_empty();
                    send |= ui.add_enabled(ready, Button::new("Send")).clicked();
                }
            });
        });
        if send {
            self.send_draft(ui.ctx());
            response.request_focus();
        }
    }

    fn model_picker(&mut self, ui: &mut Ui) {
        let before = self.settings.provider.clone();
        ComboBox::from_id_salt("provider")
            .width(150.0)
            .selected_text(self.settings.current().name.clone())
            .show_ui(ui, |ui| {
                for p in &self.settings.providers {
                    ui.selectable_value(&mut self.settings.provider, p.id.clone(), &p.name);
                }
            });
        let mut changed = before != self.settings.provider;

        let id = self.settings.provider.clone();
        let loading = self.loading_models.contains(&id);
        let mut refresh = false;
        let provider = self.settings.current_mut();
        let selected = if provider.model.is_empty() {
            "Choose a model".to_owned()
        } else {
            provider.model.clone()
        };
        ComboBox::from_id_salt("model")
            .width(220.0)
            .selected_text(selected)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show_ui(ui, |ui| {
                ui.weak("Type a model name, or pick one:");
                changed |= ui.text_edit_singleline(&mut provider.model).changed();
                if loading {
                    ui.spinner();
                } else {
                    refresh = ui.button("Get the current list").clicked();
                }
                // Typing narrows the list, unless it already names a listed model.
                let typed = provider.model.to_lowercase();
                let exact = provider.models.contains(&provider.model);
                let mut picked = None;
                for model in &provider.models {
                    if (exact || model.to_lowercase().contains(&typed))
                        && ui
                            .selectable_label(*model == provider.model, model)
                            .clicked()
                    {
                        picked = Some(model.clone());
                    }
                }
                if let Some(model) = picked {
                    provider.model = model;
                    changed = true;
                    ui.close();
                }
            });
        if refresh {
            let provider = self.settings.current().clone();
            self.fetch_models(&provider, ui.ctx());
        }
        if changed {
            self.save_settings();
        }
        let current = self.settings.current();
        if current.is_built_in() && self.keys.get(&id) == Some(&KeySource::Missing) {
            let text = RichText::new("Add an API key").color(ui.visuals().warn_fg_color);
            if ui.button(text).clicked() {
                self.settings_open = true;
            }
        }
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let mut changed = false;
        let mut test = None;
        let mut save_key = None;
        let mut remove_key = None;
        let mut close = false;
        let response = Modal::new(egui::Id::unique("settings")).show(ctx, |ui| {
            ui.set_width(600.0);
            ui.heading("Settings");
            if appearance_settings(ui, &mut self.settings.appearance) {
                theme::apply(ctx, &self.settings.appearance);
                changed = true;
            }
            ui.separator();
            ui.strong("Providers");
            ui.label(if secrets::CAN_SAVE {
                "API keys are kept in this computer's credential store. They are never part of a project."
            } else {
                "On this system, set API keys as environment variables before starting Waypack."
            });
            ScrollArea::vertical()
                .max_height(ctx.content_rect().height() - 380.0)
                .show(ui, |ui| {
                    for p in &mut self.settings.providers {
                        ui.push_id(p.id.clone(), |ui| {
                            ui.separator();
                            let source = self.keys.get(&p.id).copied().unwrap_or(KeySource::Missing);
                            ui.horizontal(|ui| {
                                ui.strong(&p.name);
                                ui.weak(match source {
                                    KeySource::Saved => "Key saved".to_owned(),
                                    KeySource::Environment => format!("Key from {}", p.key_env),
                                    KeySource::Missing if p.is_built_in() => "No key".to_owned(),
                                    KeySource::Missing => "No key (fine for local models)".to_owned(),
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if !p.is_built_in() && ui.small_button("Remove").clicked() {
                                        self.dialog = Some(Dialog::RemoveProvider(p.id.clone()));
                                    }
                                    if self.loading_models.contains(&p.id) {
                                        ui.spinner();
                                    } else if ui.small_button("Test connection").clicked() {
                                        test = Some(p.clone());
                                    }
                                    if !p.models.is_empty() {
                                        ui.weak(format!("{} models", p.models.len()));
                                    }
                                });
                            });
                            egui::Grid::new("fields").num_columns(2).show(ui, |ui| {
                                if !p.is_built_in() {
                                    ui.label("Name");
                                    changed |= wide_edit(ui, &mut p.name, false).changed();
                                    ui.end_row();
                                    ui.label("Protocol");
                                    ComboBox::from_id_salt("protocol")
                                        .selected_text(protocol_name(p.protocol))
                                        .show_ui(ui, |ui| {
                                            for option in
                                                [Protocol::ChatCompletions, Protocol::AnthropicMessages]
                                            {
                                                changed |= ui
                                                    .selectable_value(
                                                        &mut p.protocol,
                                                        option,
                                                        protocol_name(option),
                                                    )
                                                    .changed();
                                            }
                                        });
                                    ui.end_row();
                                    ui.label("Address");
                                    changed |= wide_edit(ui, &mut p.base_url, false).changed();
                                    ui.end_row();
                                }
                                if secrets::CAN_SAVE {
                                    ui.label("API key");
                                    ui.horizontal(|ui| {
                                        let input = self.key_inputs.entry(p.id.clone()).or_default();
                                        wide_edit(ui, input, true);
                                        let ready = !input.trim().is_empty();
                                        if ui.add_enabled(ready, Button::new("Save")).clicked() {
                                            save_key = Some((p.clone(), input.trim().to_owned()));
                                        }
                                        if source == KeySource::Saved && ui.button("Forget").clicked() {
                                            remove_key = Some(p.id.clone());
                                        }
                                    });
                                    ui.end_row();
                                }
                            });
                        });
                    }
                });
            ui.separator();
            if let Some(banner) = &self.banner {
                let color = if banner.is_error {
                    ui.visuals().error_fg_color
                } else {
                    ui.visuals().text_color()
                };
                ui.colored_label(color, &banner.text);
            }
            ui.horizontal(|ui| {
                if ui
                    .button("Add another provider")
                    .on_hover_text("Any service with an OpenAI-compatible API, such as Ollama, LM Studio or OpenRouter")
                    .clicked()
                {
                    let id = unused_provider_id(&self.settings.providers);
                    self.settings.providers.push(Provider::custom(id));
                    changed = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = ui.button("Done").clicked();
                });
            });
        });
        if changed {
            self.save_settings();
        }
        if let Some((provider, key)) = save_key {
            let result = secrets::save(&provider.id, &key);
            if self.check(result).is_some() {
                self.key_inputs.remove(&provider.id);
                self.refresh_keys();
                self.banner = None;
                test = Some(provider);
            }
        }
        if let Some(id) = remove_key {
            let result = secrets::delete(&id);
            self.check(result);
            self.refresh_keys();
        }
        if let Some(provider) = test {
            self.banner = None;
            self.fetch_models(&provider, ctx);
        }
        if close || (response.should_close() && self.dialog.is_none()) {
            self.settings_open = false;
            self.key_inputs.clear();
        }
    }

    fn show_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let mut confirmed = false;
        let mut cancelled = false;
        let response = Modal::new(egui::Id::unique("dialog")).show(ctx, |ui| {
            ui.set_width(380.0);
            let action = match &mut dialog {
                Dialog::NewProject(name) => {
                    ui.heading("New project");
                    let edit = ui.add(
                        TextEdit::singleline(name)
                            .hint_text("Project name")
                            .desired_width(f32::INFINITY),
                    );
                    confirmed = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    if !edit.lost_focus() {
                        edit.request_focus();
                    }
                    "Create"
                }
                Dialog::DeleteChat(id) => {
                    let title = self.project.as_ref().and_then(|p| p.chat(id));
                    ui.heading("Delete this chat?");
                    ui.label(title.map_or("", |c| c.title.as_str()));
                    ui.label("This cannot be undone.");
                    "Delete"
                }
                Dialog::RemoveFile(name) => {
                    ui.heading("Remove this file?");
                    ui.label(format!(
                        "{name} will be deleted from the project folder. The file you added it from is not touched."
                    ));
                    "Remove"
                }
                Dialog::RemoveProvider(_) => {
                    ui.heading("Remove this provider?");
                    ui.label("Its saved API key is removed too.");
                    "Remove"
                }
            };
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let ready = !matches!(&dialog, Dialog::NewProject(name) if name.trim().is_empty());
                confirmed |= ui.add_enabled(ready, Button::new(action)).clicked();
                confirmed &= ready;
                cancelled = ui.button("Cancel").clicked();
            });
        });
        if !confirmed {
            if !cancelled && !response.should_close() {
                self.dialog = Some(dialog);
            }
            return;
        }
        match dialog {
            Dialog::NewProject(name) => self.create_project(&name),
            Dialog::DeleteChat(id) => {
                if let Some(project) = &mut self.project {
                    let result = project.delete_chat(&id);
                    if self.check(result).is_some() && self.chat_id.as_ref() == Some(&id) {
                        self.chat_id = None;
                    }
                }
            }
            Dialog::RemoveFile(name) => {
                if let Some(project) = &mut self.project {
                    let result = project.remove_file(&name);
                    self.check(result);
                    self.context_changed();
                }
            }
            Dialog::RemoveProvider(id) => {
                let result = secrets::delete(&id);
                if self.check(result).is_some() {
                    self.settings.providers.retain(|p| p.id != id);
                    self.settings.provider = self.settings.current().id.clone();
                    self.save_settings();
                }
            }
        }
    }

    fn welcome(&mut self, ui: &mut Ui) {
        ui.add_space(ui.available_height() * 0.3);
        ui.vertical_centered(|ui| {
            ui.heading("Carry your project between AI providers");
            ui.label("A project holds your instructions, notes, files and chats.");
            ui.add_space(8.0);
            if ui.button("Create a project").clicked() {
                self.dialog = Some(Dialog::NewProject(String::new()));
            }
            if ui.button("Import a zip…").clicked() {
                self.import();
            }
        });
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_events();
        // Ctrl and +/- also change the size, so remember that too.
        let size = (ctx.zoom_factor() * 100.0).round() as u16;
        if size != (self.settings.appearance.zoom() * 100.0).round() as u16 {
            self.settings.appearance.size = size;
            self.save_settings();
        }
        if let Some(at) = self.edited_at {
            match AUTOSAVE_AFTER.checked_sub(at.elapsed()) {
                Some(left) if !left.is_zero() => ctx.request_repaint_after(left),
                _ => {
                    self.save_context();
                }
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            let files = i.raw.dropped_files.iter();
            files.map(|f| f.path().to_owned()).collect()
        });
        if !dropped.is_empty() && self.project.is_some() {
            self.tab = Tab::Context;
            self.add_files(dropped);
        }

        Panel::left("sidebar")
            .default_size(230.0)
            .size_range(180.0..=400.0)
            .show(ui, |ui| self.sidebar(ui));
        CentralPanel::default()
            .frame(Frame::central_panel(ui.style()).inner_margin(12))
            .show(ui, |ui| {
                if !self.settings_open {
                    self.show_banner(ui);
                }
                if self.project.is_none() {
                    self.welcome(ui);
                    return;
                }
                self.top_bar(ui);
                ui.separator();
                match self.tab {
                    Tab::Chat => self.chat_tab(ui),
                    Tab::Context => self.context_tab(ui),
                }
            });
        self.settings_window(&ctx);
        self.show_dialog(&ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.stop_reply();
        self.save_context();
    }
}

fn show_message(ui: &mut Ui, cache: &mut CommonMarkCache, message: &Message) {
    match message.role {
        Role::User => {
            let fill = ui.visuals().faint_bg_color;
            Frame::group(ui.style()).fill(fill).show(ui, |ui| {
                ui.set_width(ui.available_width());
                // Shown as typed: people do not expect their own text to be formatted.
                ui.add(egui::Label::new(&message.content).wrap());
            });
        }
        Role::Assistant => {
            ui.horizontal(|ui| {
                ui.weak(format!(
                    "{} · {}",
                    message.provider.as_deref().unwrap_or("Unknown"),
                    message.model.as_deref().unwrap_or("unknown model")
                ));
                if ui.small_button("Copy").clicked() {
                    ui.ctx().copy_text(message.content.clone());
                }
            });
            CommonMarkViewer::new().show(ui, cache, &message.content);
        }
    }
    if let Some(notice) = &message.notice {
        ui.colored_label(warn_color(ui), notice);
    }
    ui.add_space(8.0);
}

fn warn_color(ui: &Ui) -> Color32 {
    ui.visuals().warn_fg_color
}

/// Draws the appearance settings and returns whether one changed.
fn appearance_settings(ui: &mut Ui, appearance: &mut Appearance) -> bool {
    let before = appearance.clone();
    ui.strong("Appearance");
    egui::Grid::new("appearance").num_columns(2).show(ui, |ui| {
        ui.label("Theme");
        ui.horizontal(|ui| {
            for (theme, name) in [
                (ThemeChoice::Dark, "Dark"),
                (ThemeChoice::Light, "Light"),
                (ThemeChoice::System, "Match system"),
            ] {
                ui.selectable_value(&mut appearance.theme, theme, name);
            }
        });
        ui.end_row();
        ui.label("Accent color");
        ui.horizontal(|ui| {
            for accent in Accent::ALL {
                let dot = RichText::new("■").size(20.0).color(theme::color(accent));
                ui.selectable_value(&mut appearance.accent, accent, dot)
                    .on_hover_text(format!("{accent:?}"));
            }
        });
        ui.end_row();
        ui.label("Text size");
        ui.horizontal(|ui| {
            for size in Appearance::SIZES {
                ui.selectable_value(&mut appearance.size, size, format!("{size}%"));
            }
        });
        ui.end_row();
    });
    *appearance != before
}

fn wide_edit(ui: &mut Ui, text: &mut String, password: bool) -> egui::Response {
    ui.add(
        TextEdit::singleline(text)
            .password(password)
            .desired_width(330.0),
    )
}

fn protocol_name(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::ChatCompletions => "OpenAI-compatible",
        Protocol::AnthropicMessages => "Anthropic Messages",
    }
}

fn unused_provider_id(providers: &[Provider]) -> String {
    (1..)
        .map(|n| format!("custom-{n}"))
        .find(|id| !providers.iter().any(|p| p.id == *id))
        .unwrap_or_default()
}

/// 1234567 becomes "1,234,567".
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}
