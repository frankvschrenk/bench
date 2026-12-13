//! Users: admin for the dev IdP that runs inside the bench backend.
//
// Left the user list (Neu / Aktualisieren), right the selected user: email
// (= login name) and username, the group list, set password, delete. A status
// line shows whether the IdP is up and its issuer.
//
// Second view (content switcher): SCIM-Ziele – where the bench delivers its
// users (SCIM 2.0, like Entra ID at a customer), with status per target.
//
// Groups carry the authorization contract: oos derives a role by splitting
// each group name on "-" and ranking admin > manager > user, so the group
// input hints at the "oos-admin" shape.

use std::sync::Arc;

use carbon_egui::theme::color;
use carbon_egui::{
    Button, ButtonKind, ButtonSize, ContentSwitcher, Form, Icon, Modal, ModalSize, StructuredList, Tag, TagColor, TagSize, TextInput, Toast, Toasts,
};
use egui::{Key, RichText, Ui};
use tokio::runtime::Runtime;

use super::style;
use super::task::{self, Pending};
use crate::iam::{self, scim::ZielInfo, store::IamUser, IamInfo, IamState};

const ANSICHT_SCIM: usize = 1;

const GROUP_HINT: &str = "Die Rolle ergibt sich aus dem Gruppennamen, geteilt an „-“: admin > manager > user, z. B. oos-admin.";

enum Reply {
    Info(IamInfo),
    Users(Result<Vec<IamUser>, String>),
    Created(Result<IamUser, String>),
    Done(&'static str, Result<(), String>),
    Ziele(Result<Vec<ZielInfo>, String>),
    /// SCIM-Aktion fertig: Überschrift, Ergebnistext
    Scim(&'static str, Result<String, String>),
}

pub struct UsersView {
    iam: Arc<IamState>,
    pending: Vec<Pending<Reply>>,
    loaded: bool,
    loading: bool,
    info: Option<IamInfo>,
    users: Vec<IamUser>,
    selected: Option<usize>,
    selected_id: Option<i32>,

    // Editor for the selected user
    email: String,
    username: String,
    groups: Vec<String>,
    group_input: String,
    password: String,

    // New-user dialog
    new_open: bool,
    n_email: String,
    n_username: String,
    n_password: String,
    n_groups: Vec<String>,
    n_group_input: String,

    delete_open: bool,

    // SCIM-Ziele
    ansicht: usize,
    ziele: Vec<ZielInfo>,
    ziele_fehler: Option<String>,
    ziele_geladen: Option<std::time::Instant>,
    ziele_laden: bool,
    scim_busy: bool,
    z_name: String,
    z_url: String,
    z_token: String,
    ziel_weg: Option<String>,
}

impl UsersView {
    pub fn new(iam: Arc<IamState>) -> Self {
        Self {
            iam,
            pending: Vec::new(),
            loaded: false,
            loading: false,
            info: None,
            users: Vec::new(),
            selected: None,
            selected_id: None,
            email: String::new(),
            username: String::new(),
            groups: Vec::new(),
            group_input: String::new(),
            password: String::new(),
            new_open: false,
            n_email: String::new(),
            n_username: String::new(),
            n_password: String::new(),
            n_groups: vec!["oos-user".into()],
            n_group_input: String::new(),
            delete_open: false,
            // BENCH_ANSICHT=scim: gleich die SCIM-Ziele (Bildschirmfoto mit BENCH_PAGE=2)
            ansicht: if std::env::var("BENCH_ANSICHT").is_ok_and(|a| a == "scim") { ANSICHT_SCIM } else { 0 },
            ziele: Vec::new(),
            ziele_fehler: None,
            ziele_geladen: None,
            ziele_laden: false,
            scim_busy: false,
            z_name: String::new(),
            z_url: String::new(),
            z_token: String::new(),
            ziel_weg: None,
        }
    }

    fn reload_ziele(&mut self, rt: &Runtime, ctx: &egui::Context) {
        self.ziele_laden = true;
        self.ziele_geladen = Some(std::time::Instant::now());
        self.run(rt, ctx, |s| Box::pin(async move { Reply::Ziele(iam::scim_list(&s).await) }));
    }

    fn scim_aktion(&mut self, rt: &Runtime, ctx: &egui::Context, f: impl FnOnce(Arc<IamState>) -> task::BoxFuture<Reply>) {
        self.scim_busy = true;
        self.run(rt, ctx, f);
    }

    fn run(&mut self, rt: &Runtime, ctx: &egui::Context, f: impl FnOnce(Arc<IamState>) -> task::BoxFuture<Reply>) {
        let fut = f(self.iam.clone());
        self.pending.push(task::spawn(rt, ctx, fut));
    }

    fn reload(&mut self, rt: &Runtime, ctx: &egui::Context) {
        self.loading = true;
        self.run(rt, ctx, |s| Box::pin(async move { Reply::Info(iam::iam_info(&s).await) }));
        self.run(rt, ctx, |s| Box::pin(async move { Reply::Users(iam::iam_list(&s).await) }));
    }

    fn select(&mut self, index: Option<usize>) {
        self.selected = index;
        let user = index.and_then(|i| self.users.get(i)).cloned();
        self.selected_id = user.as_ref().map(|u| u.id);
        if let Some(u) = user {
            self.email = u.email;
            self.username = u.username;
            self.groups = u.groups;
        }
        self.group_input.clear();
        self.password.clear();
    }

    fn handle_replies(&mut self, rt: &Runtime, ctx: &egui::Context, toasts: &mut Toasts) {
        for reply in task::drain(&mut self.pending) {
            match reply {
                Reply::Info(info) => self.info = Some(info),
                Reply::Users(Ok(users)) => {
                    self.loading = false;
                    self.users = users;
                    // Keep the selection on the same user across reloads.
                    let index = self.selected_id.and_then(|id| self.users.iter().position(|u| u.id == id));
                    self.select(index);
                }
                Reply::Users(Err(e)) => {
                    self.loading = false;
                    self.users.clear();
                    self.select(None);
                    // A stopped IdP already shows its reason in the status line.
                    if self.info.as_ref().is_some_and(|i| i.running) {
                        toasts.add(Toast::error("Benutzer nicht geladen").subtitle(e));
                    }
                }
                Reply::Created(Ok(user)) => {
                    toasts.add(Toast::success("Benutzer angelegt").subtitle(user.email.clone()));
                    self.selected_id = Some(user.id);
                    self.new_open = false;
                    self.n_email.clear();
                    self.n_username.clear();
                    self.n_password.clear();
                    self.n_groups = vec!["oos-user".into()];
                    self.reload(rt, ctx);
                }
                Reply::Created(Err(e)) => toasts.add(Toast::error("Anlegen fehlgeschlagen").subtitle(e)),
                Reply::Done(what, Ok(())) => {
                    toasts.add(Toast::success(what));
                    self.reload(rt, ctx);
                }
                Reply::Done(what, Err(e)) => toasts.add(Toast::error(format!("{what}: fehlgeschlagen")).subtitle(e)),
                Reply::Ziele(r) => {
                    self.ziele_laden = false;
                    match r {
                        Ok(z) => {
                            self.ziele = z;
                            self.ziele_fehler = None;
                        }
                        Err(e) => self.ziele_fehler = Some(e),
                    }
                }
                Reply::Scim(what, r) => {
                    self.scim_busy = false;
                    match r {
                        Ok(m) => toasts.add(Toast::success(what).subtitle(m)),
                        Err(e) => toasts.add(Toast::error(format!("{what}: fehlgeschlagen")).subtitle(e)),
                    }
                    self.reload_ziele(rt, ctx);
                }
            }
        }
    }

    pub fn show(&mut self, ui: &mut Ui, rt: &Runtime, toasts: &mut Toasts) {
        let ctx = ui.ctx().clone();
        if !self.loaded {
            self.loaded = true;
            self.reload(rt, &ctx);
        }
        self.handle_replies(rt, &ctx, toasts);

        ui.add(ContentSwitcher::new("users-ansicht", &["Benutzer", "SCIM-Ziele"], &mut self.ansicht).width(320.0).height(32.0).label("Ansicht"));
        ui.add_space(24.0);
        if self.ansicht == ANSICHT_SCIM {
            // Stand alle 3 s nachladen, solange die Ansicht offen ist
            if !self.ziele_laden && self.ziele_geladen.is_none_or(|t| t.elapsed().as_secs() >= 3) {
                self.reload_ziele(rt, &ctx);
            }
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.scim_view(ui, rt, &ctx));
            self.scim_dialogs(rt, &ctx);
            return;
        }

        egui::Panel::left("users-list")
            .exact_size(320.0)
            .resizable(false)
            .frame(egui::Frame::NONE.inner_margin(egui::Margin { left: 0, right: 24, top: 0, bottom: 0 }))
            .show(ui, |ui| self.list(ui, rt, &ctx));
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.inner_margin(egui::Margin { left: 24, right: 0, top: 0, bottom: 0 }))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.detail(ui, rt, &ctx));
            });

        self.dialogs(rt, &ctx);
    }

    fn list(&mut self, ui: &mut Ui, rt: &Runtime, ctx: &egui::Context) {
        style::page_title(ui, "Benutzer", "Dev-IdP der Bench (OAuth2/PKCE, Benutzer in Postgres).");
        ui.horizontal(|ui| {
            if ui.add(Button::new("Neu").icon(Icon::Add).size(ButtonSize::Small).compact(true)).clicked() {
                self.new_open = true;
            }
            ui.add_space(8.0);
            let label = if self.loading { "Lädt …" } else { "Aktualisieren" };
            if ui
                .add(Button::new(label).kind(ButtonKind::Ghost).size(ButtonSize::Small).compact(true).disabled(self.loading))
                .clicked()
            {
                self.reload(rt, ctx);
            }
        });
        ui.add_space(16.0);
        if let Some(info) = &self.info {
            let text = if info.running { format!("IdP {}", info.issuer) } else { format!("IdP {}", info.status) };
            let color = if info.running { color::TEXT_HELPER } else { color::TEXT_ERROR };
            ui.label(RichText::new(text).size(12.0).color(color)).on_hover_text(&info.status);
            ui.add_space(16.0);
        }
        if self.users.is_empty() {
            ui.label(style::helper(if self.loading { "Lädt …" } else { "Noch keine Benutzer." }));
            return;
        }
        let rows: Vec<[String; 2]> = self
            .users
            .iter()
            .map(|u| [if u.active { u.username.clone() } else { format!("{} (gesperrt)", u.username) }, u.email.clone()])
            .collect();
        let mut selected = self.selected;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            StructuredList::new("users", &["Name", "E-Mail"], &rows)
                .label("Benutzer")
                .selectable(&mut selected)
                .condensed(true)
                .show(ui);
        });
        if selected != self.selected {
            self.select(selected);
        }
    }

    fn detail(&mut self, ui: &mut Ui, rt: &Runtime, ctx: &egui::Context) {
        let Some(user) = self.selected.and_then(|i| self.users.get(i)).cloned() else {
            ui.add_space(8.0);
            ui.label(style::helper("Links einen Benutzer wählen."));
            return;
        };
        let id = user.id;
        let identity_changed = self.email.trim() != user.email || self.username.trim() != user.username;
        let groups_changed = self.groups != user.groups;

        Form::new().width(520.0).show(ui, |form| {
            form.full(|ui| style::page_title(ui, &user.username, &format!("Benutzer-Nr. {id}")));
            form.full(|ui| {
                ui.add(
                    TextInput::new(&mut self.email)
                        .label("E-Mail")
                        .helper_text("Anmeldename – Apps wie ephemerline nutzen ihn als Benutzerschlüssel"),
                )
            });
            form.full(|ui| ui.add(TextInput::new(&mut self.username).label("Benutzername").helper_text("Anzeigename im Token")));
            form.full(|ui| {
                let ok = ui
                    .add(
                        Button::new("Speichern")
                            .size(ButtonSize::Medium)
                            .disabled(!identity_changed || self.email.trim().is_empty()),
                    )
                    .clicked();
                if ok {
                    let (email, username) = (self.email.trim().to_string(), self.username.trim().to_string());
                    self.run(rt, ctx, move |s| {
                        Box::pin(async move { Reply::Done("Gespeichert", iam::iam_update(&s, id, email, username).await.map(|_| ())) })
                    });
                }
            });

            form.section("Gruppen");
            form.full(|ui| group_editor(ui, "groups", &mut self.groups, &mut self.group_input, false));
            form.full(|ui| {
                if ui.add(Button::new("Gruppen speichern").size(ButtonSize::Medium).disabled(!groups_changed)).clicked() {
                    let groups = self.groups.clone();
                    self.run(rt, ctx, move |s| {
                        Box::pin(async move { Reply::Done("Gruppen gespeichert", iam::iam_set_groups(&s, id, groups).await) })
                    });
                }
            });

            form.section("Passwort setzen");
            form.full(|ui| ui.add(TextInput::new(&mut self.password).label("Neues Passwort").password(true)));
            form.full(|ui| {
                let set = ui
                    .add(
                        Button::new("Passwort setzen")
                            .kind(ButtonKind::Secondary)
                            .size(ButtonSize::Medium)
                            .disabled(self.password.is_empty()),
                    )
                    .clicked();
                if set {
                    let password = std::mem::take(&mut self.password);
                    self.run(rt, ctx, move |s| {
                        Box::pin(async move { Reply::Done("Passwort geändert", iam::iam_set_password(&s, id, password).await) })
                    });
                }
            });

            form.section("Sperre");
            form.full(|ui| {
                let text = if user.active {
                    "Aktiv. Gesperrte Benutzer können sich nicht anmelden; SCIM-Ziele erfahren es sofort (active=false)."
                } else {
                    "Gesperrt: keine Anmeldung, an den SCIM-Zielen active=false."
                };
                ui.label(style::helper(text));
            });
            form.full(|ui| {
                let label = if user.active { "Sperren" } else { "Entsperren" };
                if ui.add(Button::new(label).kind(ButtonKind::Secondary).size(ButtonSize::Medium)).clicked() {
                    let active = !user.active;
                    let what = if active { "Entsperrt" } else { "Gesperrt" };
                    self.run(rt, ctx, move |s| Box::pin(async move { Reply::Done(what, iam::iam_set_active(&s, id, active).await) }));
                }
            });

            form.section("Gefahrenbereich");
            form.full(|ui| {
                if ui
                    .add(Button::new("Benutzer löschen").kind(ButtonKind::DangerTertiary).icon(Icon::TrashCan).size(ButtonSize::Medium))
                    .clicked()
                {
                    self.delete_open = true;
                }
            });
        });
    }

    fn dialogs(&mut self, rt: &Runtime, ctx: &egui::Context) {
        let can_create = !self.n_email.trim().is_empty() && !self.n_password.is_empty();
        let mut create = false;
        let r = Modal::new("new-user", &mut self.new_open)
            .title("Neuer Benutzer")
            .size(ModalSize::Small)
            .primary("Anlegen")
            .secondary("Abbrechen")
            .primary_disabled(!can_create)
            .close_on_backdrop(false)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 16.0;
                ui.add(TextInput::new(&mut self.n_email).label("E-Mail").placeholder("user@example.com").on_layer(true));
                ui.add(TextInput::new(&mut self.n_username).label("Benutzername").placeholder("leer = E-Mail").on_layer(true));
                ui.add(TextInput::new(&mut self.n_password).label("Passwort").password(true).on_layer(true));
                ui.label(RichText::new("Gruppen").size(12.0).color(color::TEXT_SECONDARY));
                group_editor(ui, "new-groups", &mut self.n_groups, &mut self.n_group_input, true);
            });
        if r.is_some_and(|r| r.primary) && can_create {
            create = true;
        }
        if create {
            let email = self.n_email.trim().to_string();
            let username = match self.n_username.trim() {
                "" => email.clone(),
                name => name.to_string(),
            };
            let (password, groups) = (self.n_password.clone(), self.n_groups.clone());
            self.run(rt, ctx, move |s| {
                Box::pin(async move { Reply::Created(iam::iam_create(&s, email, username, password, groups).await) })
            });
        }

        let target = self.selected.and_then(|i| self.users.get(i)).cloned();
        let label = target.as_ref().map(|u| u.email.clone()).unwrap_or_default();
        let r = Modal::new("delete-user", &mut self.delete_open)
            .title("Benutzer löschen?")
            .label(label.clone())
            .size(ModalSize::ExtraSmall)
            .primary("Löschen")
            .secondary("Abbrechen")
            .danger(true)
            .show(ctx, |ui| {
                ui.label(format!("„{label}“ wird gelöscht. Das lässt sich nicht rückgängig machen."));
            });
        if r.is_some_and(|r| r.primary) {
            self.delete_open = false;
            if let Some(u) = target {
                self.selected_id = None;
                self.run(rt, ctx, move |s| Box::pin(async move { Reply::Done("Benutzer gelöscht", iam::iam_delete(&s, u.id).await) }));
            }
        }
    }

    fn scim_view(&mut self, ui: &mut Ui, rt: &Runtime, ctx: &egui::Context) {
        style::page_title(
            ui,
            "SCIM-Ziele",
            "Die Bench liefert ihre Benutzer per SCIM 2.0 an Anwendungen – wie Entra ID beim Kunden: bei jeder Änderung sofort, sonst alle 10 Minuten.",
        );
        ui.horizontal(|ui| {
            let alle = Button::new("Abgleich jetzt").icon(Icon::Send).size(ButtonSize::Small).compact(true).disabled(self.scim_busy || self.ziele.is_empty());
            if ui.add(alle).clicked() {
                self.scim_aktion(rt, ctx, |s| {
                    Box::pin(async move { Reply::Scim("Abgleich", iam::scim_sync(&s, None).await.map(|z| zusammenfassung(&z))) })
                });
            }
        });
        ui.add_space(16.0);
        if let Some(e) = &self.ziele_fehler {
            ui.label(RichText::new(e).size(12.0).color(color::TEXT_ERROR));
            ui.add_space(16.0);
        }
        if self.ziele.is_empty() && self.ziele_fehler.is_none() {
            ui.label(style::helper("Noch kein Ziel. ephemerline: per MCP scim_token_create ein Token holen (oder tools/scim_bench.sh), dann unten eintragen."));
            ui.add_space(16.0);
        }
        for z in self.ziele.clone() {
            egui::Frame::NONE.fill(color::LAYER_01).inner_margin(egui::Margin::symmetric(16, 12)).show(ui, |ui| {
                ui.set_width(ui.available_width().min(720.0));
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&z.name).size(16.0).color(color::TEXT_PRIMARY));
                    ui.add_space(8.0);
                    let (t, c) = match z.ok {
                        Some(true) => ("ok", TagColor::Green),
                        Some(false) => ("Fehler", TagColor::Red),
                        None => ("wartet", TagColor::Gray),
                    };
                    Tag::new(t).color(c).size(TagSize::Small).show(ui);
                    if !z.token_gesetzt {
                        Tag::new("kein Token").color(TagColor::Magenta).size(TagSize::Small).show(ui);
                    }
                });
                ui.add_space(4.0);
                ui.label(style::helper(&z.url));
                ui.add_space(8.0);
                if !z.meldung.is_empty() {
                    let c = if z.ok == Some(false) { color::TEXT_ERROR } else { color::TEXT_SECONDARY };
                    ui.label(RichText::new(&z.meldung).size(13.0).color(c));
                }
                let wann = match &z.zuletzt {
                    Some(t) => format!("Zuletzt {t} · nächster Lauf in {} s", z.naechster_lauf_s),
                    None => "Noch nicht gelaufen".to_string(),
                };
                let wann = if z.fehlversuche > 0 { format!("{wann} · {} Fehlversuch(e) in Folge", z.fehlversuche) } else { wann };
                ui.label(style::helper(wann));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let busy = self.scim_busy;
                    if ui.add(Button::new("Testen").kind(ButtonKind::Tertiary).size(ButtonSize::Small).disabled(busy)).clicked() {
                        let n = z.name.clone();
                        self.scim_aktion(rt, ctx, move |s| Box::pin(async move { Reply::Scim("Test", iam::scim_test(&s, n).await) }));
                    }
                    ui.add_space(8.0);
                    if ui.add(Button::new("Abgleich").kind(ButtonKind::Tertiary).size(ButtonSize::Small).disabled(busy)).clicked() {
                        let n = z.name.clone();
                        self.scim_aktion(rt, ctx, move |s| {
                            Box::pin(async move { Reply::Scim("Abgleich", iam::scim_sync(&s, Some(n)).await.map(|z| zusammenfassung(&z))) })
                        });
                    }
                    ui.add_space(8.0);
                    if ui.add(Button::new("Bearbeiten").kind(ButtonKind::Ghost).size(ButtonSize::Small)).clicked() {
                        self.z_name = z.name.clone();
                        self.z_url = z.url.clone();
                        self.z_token.clear();
                    }
                    ui.add_space(8.0);
                    if ui.add(Button::new("Entfernen").kind(ButtonKind::DangerGhost).icon(Icon::TrashCan).size(ButtonSize::Small)).clicked() {
                        self.ziel_weg = Some(z.name.clone());
                    }
                });
            });
            ui.add_space(16.0);
        }

        let vorhanden = self.ziele.iter().any(|z| z.name == self.z_name.trim());
        let ok = !self.z_name.trim().is_empty() && !self.z_url.trim().is_empty() && (vorhanden || !self.z_token.trim().is_empty());
        Form::new().width(520.0).show(ui, |form| {
            form.section(if vorhanden { "Ziel ändern" } else { "Ziel hinzufügen" });
            form.full(|ui| ui.add(TextInput::new(&mut self.z_name).label("Name").placeholder("demo").helper_text("Buchstaben, Ziffern, - _ .")));
            form.full(|ui| {
                ui.add(
                    TextInput::new(&mut self.z_url)
                        .label("Basis-URL")
                        .placeholder("http://127.0.0.1:3020/scim/v2")
                        .helper_text("SCIM-Endpunkt der Anwendung (ephemerline: <Server>/scim/v2)"),
                )
            });
            form.full(|ui| {
                let hilfe = if vorhanden { "Leer lassen = bisheriges Token behalten" } else { "Bearer-Token (ephemerline: MCP scim_token_create) – wird nur im Datenordner gespeichert" };
                ui.add(TextInput::new(&mut self.z_token).label("Token").password(true).helper_text(hilfe))
            });
            form.full(|ui| {
                if ui.add(Button::new("Speichern").size(ButtonSize::Medium).disabled(!ok || self.scim_busy)).clicked() {
                    let (n, u) = (self.z_name.trim().to_string(), self.z_url.trim().to_string());
                    let t = Some(std::mem::take(&mut self.z_token)).filter(|t| !t.trim().is_empty());
                    self.scim_aktion(rt, ctx, move |s| {
                        Box::pin(async move { Reply::Scim("SCIM-Ziel gespeichert", iam::scim_set(&s, n, u, t).await.map(|st| format!("{st} – Abgleich läuft"))) })
                    });
                }
            });
        });
    }

    fn scim_dialogs(&mut self, rt: &Runtime, ctx: &egui::Context) {
        let Some(name) = self.ziel_weg.clone() else { return };
        let mut open = true;
        let r = Modal::new("scim-weg", &mut open)
            .title("SCIM-Ziel entfernen?")
            .label(name.clone())
            .size(ModalSize::ExtraSmall)
            .primary("Entfernen")
            .secondary("Abbrechen")
            .danger(true)
            .show(ctx, |ui| {
                ui.label(format!("„{name}“ bekommt keine Benutzer mehr. Die schon gelieferten Personen bleiben dort, wie sie sind."));
            });
        if r.is_some_and(|r| r.primary) {
            open = false;
            self.scim_aktion(rt, ctx, move |s| Box::pin(async move { Reply::Scim("SCIM-Ziel entfernt", iam::scim_remove(&s, name).await.map(|_| String::new())) }));
        }
        if !open {
            self.ziel_weg = None;
        }
    }
}

/// Kurztext für den Toast nach einem Abgleich
fn zusammenfassung(z: &[ZielInfo]) -> String {
    z.iter().map(|z| format!("{}: {}", z.name, z.meldung)).collect::<Vec<_>>().join(" · ")
}

// Group list as dismissible tags plus an input; Enter or the button adds.
fn group_editor(ui: &mut Ui, id: &str, groups: &mut Vec<String>, input: &mut String, on_layer: bool) {
    if !groups.is_empty() {
        let mut remove = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
            for (i, g) in groups.iter().enumerate() {
                if Tag::new(g).size(TagSize::Medium).dismissible(true).show(ui).closed {
                    remove = Some(i);
                }
            }
        });
        if let Some(i) = remove {
            groups.remove(i);
        }
        ui.add_space(16.0);
    }
    let mut add = false;
    ui.horizontal_top(|ui| {
        let r = ui.add(
            TextInput::new(input)
                .label("Gruppe hinzufügen")
                .placeholder("oos-admin")
                .helper_text(GROUP_HINT)
                .width(320.0)
                .on_layer(on_layer)
                .id_salt((id, "input")),
        );
        if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            add = true;
        }
        ui.add_space(8.0);
        ui.vertical(|ui| {
            ui.add_space(24.0);
            if ui
                .add(Button::new("Hinzufügen").kind(ButtonKind::Tertiary).size(ButtonSize::Medium).disabled(input.trim().is_empty()))
                .clicked()
            {
                add = true;
            }
        });
    });
    let name = input.trim().to_string();
    if add && !name.is_empty() {
        if !groups.contains(&name) {
            groups.push(name);
        }
        input.clear();
    }
}
