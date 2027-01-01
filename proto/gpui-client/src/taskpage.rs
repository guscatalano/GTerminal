//! Agent tasks in the GPU window, as the app's task page (src/main.ts,
//! buildTaskPage): "New agent task" makes a branch in a worktree of its own
//! and starts an agent in it; review shows what a session changed; a task
//! is finished from there, asked first. The git is core's git.rs, run off
//! the window's thread; the words are tasks.rs's, the app's tasks.ts.

use super::*;
use gterminal_core::git;

/// The form's fields, in Tab order.
pub(crate) const F_REPO: usize = 0;
pub(crate) const F_NAME: usize = 1;
pub(crate) const F_PROMPT: usize = 2;
pub(crate) const F_BASE: usize = 3;
pub(crate) const F_SETUP: usize = 4;
const FIELD_LABELS: [&str; 5] = ["Repository", "Task name", "Prompt", "Start from", "Setup command"];

pub(crate) enum TaskPage {
    New(NewTask),
    Review(Review),
}

pub(crate) struct NewTask {
    pub fields: Vec<field::Field>,
    pub focus: usize,
    pub agent: usize,
    pub copy_env: bool,
    /// The repo the Repository field names, and the text it was asked for.
    pub info: Option<git::RepoInfo>,
    pub info_for: String,
    pub error: Option<String>,
    pub busy: bool,
}

pub(crate) struct Review {
    pub id: u32,
    pub title: String,
    pub cwd: String,
    /// None until git has answered; Some(None) outside a repo.
    pub info: Option<Option<git::RepoInfo>>,
    pub changes: Option<Result<Vec<git::Change>, String>>,
    /// The file whose diff is open, and its lines.
    pub open: Option<(String, Vec<(tasks::DiffKind, String)>)>,
    pub finish: Finish,
}

pub(crate) enum Finish {
    Idle,
    /// Asked: what it would cost ("" when nothing), and the sessions it ends.
    Armed { warn: String, said: String, ids: Vec<u32> },
    Busy,
    Failed(String),
}

impl Workspace {
    /// Repo and branch on sessions (config git_info; on unless turned off).
    pub(crate) fn git_on(&self) -> bool {
        mux::read_config()["git_info"].as_bool() != Some(false)
    }

    /// Ask git about every open pane whose answer is stale or whose folder
    /// changed, off the window's thread, one call per folder; redrawn only
    /// when something it says changed.
    pub(crate) fn refresh_git(&mut self, cx: &mut Context<Self>) {
        if self.git_asking {
            return;
        }
        if !self.git_on() {
            if !self.git_infos.is_empty() {
                self.git_infos.clear();
                cx.notify();
            }
            return;
        }
        let gone: Vec<u32> = self.git_infos.keys().filter(|id| !self.panes.contains_key(id)).copied().collect();
        for id in &gone {
            self.git_infos.remove(id);
        }
        let stale: Vec<(u32, String)> = self
            .panes
            .keys()
            .map(|id| (*id, self.pane_cwd(*id, cx)))
            .filter(|(id, cwd)| !cwd.is_empty() && self.git_infos.get(id).is_none_or(|(c, at, _)| c != cwd || at.elapsed().as_secs() >= tasks::GIT_INFO_SECS))
            .collect();
        if stale.is_empty() {
            if !gone.is_empty() {
                cx.notify();
            }
            return;
        }
        self.git_asking = true;
        cx.spawn(async move |this, cx| {
            let answers = cx
                .background_executor()
                .spawn(async move {
                    let mut by_dir: HashMap<String, Option<gterminal_core::git::RepoInfo>> = HashMap::new();
                    stale
                        .into_iter()
                        .map(|(id, cwd)| {
                            let info = by_dir.entry(cwd.to_lowercase()).or_insert_with(|| git::info(std::path::Path::new(&cwd))).clone();
                            (id, cwd, info)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                ws.git_asking = false;
                let mut changed = false;
                for (id, cwd, info) in answers {
                    if ws.git_infos.get(&id).map(|(_, _, i)| i) != Some(&info) {
                        changed = true;
                    }
                    ws.git_infos.insert(id, (cwd, Instant::now(), info));
                }
                if changed {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// A pane's folder: the shell's own word for it first, as relabel's.
    fn pane_cwd(&self, id: u32, cx: &Context<Self>) -> String {
        let Some(p) = self.panes.get(&id) else { return String::new() };
        let here = p.view.read(cx).cwd().to_string();
        if here.is_empty() { p.info.as_ref().map(|i| i.cwd.clone()).unwrap_or_default() } else { here }
    }

    pub(crate) fn open_new_task(&mut self, from: Option<u32>, cx: &mut Context<Self>) {
        self.menu = None;
        self.settings = None;
        self.history = None;
        // The page takes the keys: render focuses the window, not a pane.
        self.refocus = true;
        let pane = from.or_else(|| self.tabs.get(self.active).map(|t| t.focused));
        let cwd = pane.map(|p| self.pane_cwd(p, cx)).unwrap_or_default();
        // Quick (one rev-parse and a status), and wanted before the form
        // can say anything.
        let info = (!cwd.is_empty()).then(|| git::info(std::path::Path::new(&cwd))).flatten();
        let config = mux::read_config();
        let repo = info.as_ref().map(|i| i.main.clone()).unwrap_or_default();
        let setup = info.as_ref().and_then(|i| git::setup_for(&config, &i.main)).unwrap_or_default();
        // The last choices, kept in the config (the app keeps its own).
        let agent = config["task_agent"].as_str().and_then(|a| git::AGENTS.iter().position(|(k, _)| *k == a)).unwrap_or(0);
        let copy_env = config["task_env"].as_bool() != Some(false);
        let mut fields: Vec<field::Field> = (0..5).map(|_| field::Field::default()).collect();
        fields[F_REPO] = field::Field::new(repo.clone());
        fields[F_SETUP] = field::Field::new(setup);
        let focus = if repo.is_empty() { F_REPO } else { F_NAME };
        trace(&format!("task: new, from {}", if info.is_some() { "a repo" } else { "no repo" }));
        self.task = Some(TaskPage::New(NewTask { fields, focus, agent, copy_env, info_for: repo, info, error: None, busy: false }));
        self.blink_reset();
        cx.notify();
    }

    pub(crate) fn open_review(&mut self, id: u32, cx: &mut Context<Self>) {
        self.menu = None;
        self.settings = None;
        self.history = None;
        // The page takes the keys: render focuses the window, not a pane.
        self.refocus = true;
        let cwd = self.pane_cwd(id, cx);
        // The name the tab shows (a task's is the name it was started
        // with), as the app's titleOf: not the shell's own title.
        let title = self.tab_of(id).and_then(|i| self.tabs.get(i)).map(|t| self.title_of(t).to_string()).unwrap_or_else(|| format!("session {id}"));
        trace(&format!("task: review {id}"));
        self.task = Some(TaskPage::Review(Review { id, title, cwd: cwd.clone(), info: None, changes: None, open: None, finish: Finish::Idle }));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (info, changes) = cx
                .background_executor()
                .spawn(async move {
                    let info = (!cwd.is_empty()).then(|| git::info(std::path::Path::new(&cwd))).flatten();
                    let changes = info.as_ref().map(|i| git::changes(std::path::Path::new(&i.root)));
                    (info, changes)
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if let Some(TaskPage::Review(r)) = ws.task.as_mut() {
                    if r.id == id {
                        trace(&format!("task: review {id}: {} change(s)", changes.as_ref().and_then(|c| c.as_ref().ok()).map_or(0, |c| c.len())));
                        r.info = Some(info);
                        r.changes = changes;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn close_task(&mut self, cx: &mut Context<Self>) {
        if self.task.take().is_some() {
            trace("task: closed");
        }
        self.refocus = true;
        cx.notify();
    }

    pub(crate) fn task_key(&mut self, k: &gpui::Keystroke, cx: &mut Context<Self>) {
        if k.key == "escape" {
            return self.close_task(cx);
        }
        let Some(TaskPage::New(t)) = self.task.as_mut() else { return };
        match k.key.as_str() {
            "tab" => {
                let n = t.fields.len();
                t.focus = if k.modifiers.shift { (t.focus + n - 1) % n } else { (t.focus + 1) % n };
                if t.focus != F_REPO {
                    self.task_resolve_repo();
                }
            }
            "enter" => return self.task_start(cx),
            _ => {
                let f = t.focus;
                t.fields[f].key(k, field::clip(cx));
                t.error = None;
            }
        }
        self.blink_reset();
        cx.notify();
    }

    /// The Repository field's repo, asked again only when its text changed;
    /// and that repo's remembered setup command, if none is typed.
    fn task_resolve_repo(&mut self) {
        let Some(TaskPage::New(t)) = self.task.as_mut() else { return };
        let dir = t.fields[F_REPO].text().trim().to_string();
        if dir == t.info_for {
            return;
        }
        t.info = (!dir.is_empty()).then(|| git::info(std::path::Path::new(&dir))).flatten();
        t.info_for = dir;
        if let Some(i) = &t.info {
            if t.fields[F_SETUP].is_empty() {
                if let Some(s) = git::setup_for(&mux::read_config(), &i.main) {
                    t.fields[F_SETUP].set(s);
                }
            }
        }
    }

    pub(crate) fn task_start(&mut self, cx: &mut Context<Self>) {
        self.task_resolve_repo();
        let Some(TaskPage::New(t)) = self.task.as_mut() else { return };
        if t.busy {
            return;
        }
        let Some(info) = t.info.clone() else {
            t.error = Some(if t.fields[F_REPO].text().trim().is_empty() { "Choose a folder in a git repository.".into() } else { "That folder is not in a git repository.".into() });
            t.focus = F_REPO;
            return cx.notify();
        };
        if t.fields[F_NAME].text().trim().is_empty() {
            t.error = Some("Give the task a name.".into());
            t.focus = F_NAME;
            return cx.notify();
        }
        let config = mux::read_config();
        let shell = default_shell(&config);
        let (agent, _) = git::AGENTS[t.agent.min(git::AGENTS.len() - 1)];
        let setup = t.fields[F_SETUP].text().trim().to_string();
        let name = t.fields[F_NAME].text().trim().to_string();
        let request = git::TaskRequest {
            dir: info.root.clone(),
            name: name.clone(),
            base: Some(t.fields[F_BASE].text().trim().to_string()).filter(|b| !b.is_empty()),
            agent: agent.to_string(),
            prompt: t.fields[F_PROMPT].text().to_string(),
            setup: (!setup.is_empty()).then(|| setup.clone()),
            shell: shell.clone().unwrap_or_default(),
            copy_env: t.copy_env,
        };
        let copy_env = t.copy_env;
        t.busy = true;
        t.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let started = cx.background_executor().spawn(async move { git::start_task(&request) }).await;
            let _ = this.update(cx, |ws, cx| {
                let started = match started {
                    Ok(s) => s,
                    Err(e) => {
                        trace(&format!("task: start failed: {e}"));
                        if let Some(TaskPage::New(t)) = ws.task.as_mut() {
                            t.busy = false;
                            t.error = Some(e);
                        }
                        return cx.notify();
                    }
                };
                trace(&format!("task: started {} ({agent}, {} .env copied, setup {})", started.task.branch, started.copied.len(), !setup.is_empty()));
                let mut config = mux::read_config();
                git::remember_setup(&mut config, &started.task.repo, &setup);
                config["task_agent"] = agent.into();
                config["task_env"] = copy_env.into();
                let _ = mux::write_config(&config);
                ws.task = None;
                let command = (!started.command.is_empty()).then(|| started.command.clone());
                let made = control(Request::Create { cols: COLS, rows: ROWS, shell, cwd: Some(started.task.path.clone()), command, headless: false });
                let Some(id) = made.ok().and_then(|m| m["id"].as_u64()).map(|i| i as u32) else {
                    trace("task: the daemon made no session");
                    return cx.notify();
                };
                restore::set_name(&restore::order_path(&state_dir()), id, &name);
                name_to_daemon(id, &name);
                ws.names.insert(id, name.clone());
                match ws.open_tab(layout::leaf(id), cx) {
                    Ok(()) => ws.activate(ws.tabs.len() - 1, cx),
                    Err(e) => trace(&format!("task: tab failed: {e}")),
                }
                ws.refocus = true;
                cx.notify();
            });
        })
        .detach();
    }

    fn task_show_diff(&mut self, file: String, cx: &mut Context<Self>) {
        let Some(TaskPage::Review(r)) = self.task.as_mut() else { return };
        if r.open.as_ref().is_some_and(|(f, _)| *f == file) {
            r.open = None;
            return cx.notify();
        }
        let Some(Some(info)) = r.info.clone() else { return };
        let id = r.id;
        r.open = Some((file.clone(), Vec::new()));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let f = file.clone();
            let text = cx.background_executor().spawn(async move { git::diff(std::path::Path::new(&info.root), &f).unwrap_or_else(|e| format!("error: {e}")) }).await;
            let _ = this.update(cx, |ws, cx| {
                if let Some(TaskPage::Review(r)) = ws.task.as_mut() {
                    if r.id == id && r.open.as_ref().is_some_and(|(o, _)| *o == file) {
                        r.open = Some((file, tasks::diff_lines(&text)));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Finish: the first click says what it would cost and which sessions
    /// it ends; the second does it.
    fn task_finish(&mut self, cx: &mut Context<Self>) {
        let Some(TaskPage::Review(r)) = self.task.as_mut() else { return };
        let Some(Some(info)) = r.info.clone() else { return };
        match std::mem::replace(&mut r.finish, Finish::Busy) {
            Finish::Idle | Finish::Failed(_) => {
                let ids: Vec<u32> = self.sessions.iter().filter(|v| v["cwd"].as_str().is_some_and(|c| git::is_inside(c, &info.root))).filter_map(|v| v["id"].as_u64().map(|i| i as u32)).collect();
                let Some(TaskPage::Review(r)) = self.task.as_mut() else { return };
                r.finish = match git::task_leftovers(std::path::Path::new(&info.root)) {
                    Ok(left) => {
                        let warn = tasks::finish_warning(&left);
                        let n = ids.len();
                        let first = if warn.is_empty() { format!("Nothing is lost: everything is committed and in {}.", left.base.as_deref().unwrap_or("its base")) } else { warn.clone() };
                        let said = format!("{first} This ends {n} session{} and removes {} and the branch {}.", if n == 1 { "" } else { "s" }, info.root, info.branch);
                        Finish::Armed { warn, said, ids }
                    }
                    Err(e) => Finish::Failed(e),
                };
                cx.notify();
            }
            Finish::Armed { warn, ids, .. } => {
                let force = !warn.is_empty();
                trace(&format!("task: finish, {} session(s), force {force}", ids.len()));
                for id in &ids {
                    self.user_closed.insert(*id);
                }
                cx.notify();
                let root = info.root.clone();
                cx.spawn(async move |this, cx| {
                    let done = cx
                        .background_executor()
                        .spawn(async move {
                            for id in ids {
                                let _ = control(Request::Kill { id });
                                let _ = control(Request::Kill { id });
                            }
                            git::remove_task(std::path::Path::new(&root), force)
                        })
                        .await;
                    let _ = this.update(cx, |ws, cx| {
                        match done {
                            Ok(()) => {
                                trace("task: finished");
                                ws.task = None;
                                ws.refocus = true;
                            }
                            Err(e) => {
                                trace(&format!("task: finish failed: {e}"));
                                if let Some(TaskPage::Review(r)) = ws.task.as_mut() {
                                    r.finish = Finish::Failed(e);
                                }
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            Finish::Busy => {}
        }
    }

    pub(crate) fn task_page(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let fg = self.theme.fg;
        let bg = self.theme.bg;
        let accent = self.theme.accent;
        let ui = self.ui();
        let caret = self.blink_on();
        let Some(page) = self.task.as_ref() else { return div().into_any_element() };
        let button = |id: SharedString, label: SharedString, primary: Option<u32>| {
            let d = div().id(id).role(Role::Button).aria_label(label.clone()).px(px(12.0)).py(px(5.0)).rounded(px(5.0)).cursor_pointer().flex_none();
            match primary {
                Some(c) => d.bg(rgb(c)).text_color(rgb(bg)).font_weight(gpui::FontWeight::SEMIBOLD),
                None => d.bg(alpha(fg, 0.08)).border_1().border_color(rgb(ui.border2)),
            }
            .child(label)
        };
        let (title, body): (String, gpui::AnyElement) = match page {
            TaskPage::New(t) => {
                let mut form = div().flex().flex_col().gap(px(10.0)).max_w(px(760.0));
                form = form.child(div().text_color(rgb(ui.muted)).child("A branch of its own in a new worktree beside the repo, so agents working at once never touch each other's files."));
                for (i, label) in FIELD_LABELS.iter().enumerate() {
                    let f = &t.fields[i];
                    let focused = t.focus == i;
                    let placeholder: SharedString = match i {
                        F_REPO => "A folder in a git repository".into(),
                        F_NAME => "fix-login-redirect".into(),
                        F_PROMPT => "What should the agent do?".into(),
                        F_BASE => t.info.as_ref().map(|i| i.branch.clone()).filter(|b| b != "detached").unwrap_or_else(|| "the current branch".into()).into(),
                        _ => "npm install".into(),
                    };
                    let field_el = div()
                        .id(SharedString::from(format!("task-field-{i}")))
                        .role(Role::TextInput)
                        .aria_label(SharedString::from(format!("{label}: {}", f.text())))
                        .flex_1()
                        .min_w_0()
                        .px(px(8.0))
                        .py(px(5.0))
                        .rounded(px(5.0))
                        .border_1()
                        .border_color(if focused { rgb(accent) } else { rgb(ui.border2) })
                        .bg(rgb(ui.panel2))
                        .cursor(gpui::CursorStyle::IBeam)
                        .when(i == F_PROMPT, |d| d.font_family(SharedString::from("Cascadia Mono")))
                        .child(f.element(placeholder, focused && caret, field_look(fg, accent)))
                        .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |ws, e: &gpui::MouseDownEvent, _w, cx| {
                            if let Some(TaskPage::New(t)) = ws.task.as_mut() {
                                t.focus = i;
                                t.fields[i].press(e.position, e.modifiers.shift, e.click_count);
                            }
                            if i != F_REPO {
                                ws.task_resolve_repo();
                            }
                            ws.blink_reset();
                            cx.notify();
                        }));
                    form = form.child(div().flex().flex_row().items_center().gap(px(14.0)).child(div().w(px(130.0)).flex_none().text_color(rgb(ui.muted)).child(*label)).child(field_el));
                    let hint: Option<(String, bool)> = match i {
                        F_REPO => {
                            let typed = f.text().trim().to_string();
                            if typed != t.info_for {
                                None
                            } else {
                                match &t.info {
                                    Some(r) => Some((format!("{} · on {}{}", r.repo, r.branch, if r.changed > 0 { format!(" · {} file{} changed here (not carried into the task)", r.changed, if r.changed == 1 { "" } else { "s" }) } else { String::new() }), false)),
                                    None if !typed.is_empty() => Some(("Not a git repository".into(), true)),
                                    None => None,
                                }
                            }
                        }
                        F_SETUP => Some(("Runs in the new worktree first. Remembered for this repository.".into(), false)),
                        _ => None,
                    };
                    if let Some((h, bad)) = hint {
                        form = form.child(div().pl(px(144.0)).mt(px(-6.0)).text_size(px(11.5)).text_color(if bad { rgb(ui.danger) } else { rgb(ui.muted2) }).child(h));
                    }
                    // The agent, after the prompt's field: a choice of four.
                    if i == F_NAME {
                        let mut chips = div().flex().flex_row().gap(px(6.0));
                        for (n, (_, label)) in git::AGENTS.iter().enumerate() {
                            let on = t.agent == n;
                            chips = chips.child(
                                div()
                                    .id(SharedString::from(format!("task-agent-{n}")))
                                    .role(Role::RadioButton)
                                    .aria_label(SharedString::from(format!("Agent: {label}{}", if on { " (chosen)" } else { "" })))
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .border_1()
                                    .border_color(if on { rgb(accent) } else { rgb(ui.border2) })
                                    .when(on, |d| d.bg(alpha(accent, 0.15)).text_color(rgb(fg)))
                                    .text_color(if on { rgb(fg) } else { rgb(ui.muted) })
                                    .child(*label)
                                    .on_click(cx.listener(move |ws, _e, _w, cx| {
                                        if let Some(TaskPage::New(t)) = ws.task.as_mut() {
                                            t.agent = n;
                                        }
                                        cx.notify();
                                    })),
                            );
                        }
                        form = form.child(div().flex().flex_row().items_center().gap(px(14.0)).child(div().w(px(130.0)).flex_none().text_color(rgb(ui.muted)).child("Agent")).child(chips));
                    }
                }
                let on = t.copy_env;
                form = form.child(
                    div()
                        .id("task-env")
                        .role(Role::CheckBox)
                        .aria_label(SharedString::from(format!("Copy the repository's .env files into it: {}", if on { "on" } else { "off" })))
                        .pl(px(144.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .child(div().size(px(13.0)).rounded(px(3.0)).border_1().border_color(rgb(if on { accent } else { ui.border2 })).when(on, |d| d.bg(rgb(accent))).flex().items_center().justify_center().text_size(px(9.0)).text_color(rgb(bg)).child(if on { "✓" } else { "" }))
                        .child("Copy the repository's .env files into it (git leaves them out)")
                        .on_click(cx.listener(|ws, _e, _w, cx| {
                            if let Some(TaskPage::New(t)) = ws.task.as_mut() {
                                t.copy_env = !t.copy_env;
                            }
                            cx.notify();
                        })),
                );
                let go_label: SharedString = if t.busy { "Starting…".into() } else { "Start task".into() };
                form = form.child(
                    div()
                        .mt(px(8.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .child(button("task-go".into(), go_label, Some(accent)).on_click(cx.listener(|ws, _e, _w, cx| ws.task_start(cx))))
                        .children(t.error.clone().map(|e| div().text_color(rgb(ui.danger)).child(e))),
                );
                ("New agent task".into(), form.into_any_element())
            }
            TaskPage::Review(r) => {
                let mut col = div().flex().flex_col().gap(px(10.0)).max_w(px(900.0));
                match &r.info {
                    None => col = col.child(div().text_color(rgb(ui.muted)).child("Asking git…")),
                    Some(None) => col = col.child(div().text_color(rgb(ui.muted)).child(if r.cwd.is_empty() { "This session has not said which folder it is in.".to_string() } else { format!("{} is not in a git repository.", r.cwd) })),
                    Some(Some(info)) => {
                        col = col.child(div().text_color(rgb(ui.muted)).child(format!("{} · {}{}", info.repo, info.branch, info.base.as_ref().map(|b| format!(" · changes since it left {b}, committed or not")).unwrap_or_else(|| " · changes not yet committed".into()))));
                        match &r.changes {
                            None => col = col.child(div().text_color(rgb(ui.muted)).child("Reading the changes…")),
                            Some(Err(e)) => col = col.child(div().text_color(rgb(ui.danger)).child(e.clone())),
                            // For a task, once merged, its work is its
                            // base's: said so, as the app's.
                            Some(Ok(list)) if list.is_empty() => col = col.child(div().text_color(rgb(ui.muted)).child(if tasks::is_task(info) { format!("Everything here is in {}: nothing left to review.", info.base.as_deref().unwrap_or("its base")) } else { "Nothing has changed.".to_string() })),
                            Some(Ok(list)) => {
                                let editor = mux::read_config()["editor_command"].as_str().unwrap_or_default().to_string();
                                let mut rows = div().id("task-changes").role(Role::List).aria_label("Changed files").flex().flex_col().border_1().border_color(rgb(ui.border)).rounded(px(8.0)).overflow_hidden();
                                for (n, c) in list.iter().enumerate() {
                                    let word = tasks::status_word(&c.status).to_string();
                                    let open = r.open.as_ref().filter(|(f, _)| *f == c.path);
                                    let path = c.path.clone();
                                    let full = format!("{}\\{}", info.root, c.path.replace('/', "\\"));
                                    let editor = editor.clone();
                                    let word_c = match c.status.as_str() {
                                        "A" | "?" => tasks::ADD,
                                        "D" => ui.danger,
                                        _ => ui.muted,
                                    };
                                    let mut row = div()
                                        .id(("task-change", n))
                                        .role(Role::ListItem)
                                        .aria_label(SharedString::from(format!("{word} {} {}", c.path, tasks::line_counts(c))))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(10.0))
                                        .px(px(10.0))
                                        .py(px(6.0))
                                        .when(n > 0, |d| d.border_t_1().border_color(rgb(ui.border)))
                                        .when(open.is_some(), |d| d.bg(rgb(ui.hover)))
                                        .hover(|s| s.bg(rgb(ui.hover)))
                                        .cursor_pointer()
                                        .child(div().w(px(64.0)).flex_none().text_size(px(11.0)).text_color(rgb(word_c)).child(word))
                                        .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().font_family(SharedString::from("Cascadia Mono")).text_size(px(12.0)).child(c.path.clone()))
                                        .child(div().flex_none().text_size(px(11.0)).text_color(rgb(ui.muted2)).child(tasks::line_counts(c)))
                                        .on_click(cx.listener(move |ws, _e, _w, cx| ws.task_show_diff(path.clone(), cx)));
                                    if c.status != "D" {
                                        row = row.child(button(SharedString::from(format!("task-open-{n}")), "Open".into(), None).on_click(cx.listener(move |_ws, _e, _w, cx| {
                                            cx.stop_propagation();
                                            if let Err(e) = term::open_file(&editor, &full, 1, None) {
                                                trace(&format!("task: open failed: {e}"));
                                            }
                                        })));
                                    }
                                    rows = rows.child(row);
                                    if let Some((_, lines)) = open {
                                        let mut pre = div().id(("task-diff", n)).role(Role::Document).aria_label("Diff").flex().flex_col().py(px(8.0)).max_h(px(420.0)).overflow_y_scroll().bg(rgb(chrome::mix(bg, 0.92, 0x000000))).border_t_1().border_color(rgb(ui.border)).font_family(SharedString::from("Cascadia Mono")).text_size(px(12.0));
                                        if lines.is_empty() {
                                            pre = pre.child(div().px(px(12.0)).text_color(rgb(ui.muted2)).child("…"));
                                        }
                                        for (kind, text) in lines {
                                            let line = div().px(px(12.0)).whitespace_nowrap().child(if text.is_empty() { " ".to_string() } else { text.clone() });
                                            pre = pre.child(match kind {
                                                tasks::DiffKind::Add => line.bg(alpha(tasks::ADD, 0.14)).text_color(rgb(chrome::mix(tasks::ADD, 0.8, fg))),
                                                tasks::DiffKind::Del => line.bg(alpha(ui.danger, 0.14)).text_color(rgb(chrome::mix(ui.danger, 0.8, fg))),
                                                tasks::DiffKind::Hunk => line.text_color(rgb(accent)),
                                                tasks::DiffKind::Head => line.text_color(rgb(ui.muted2)),
                                                tasks::DiffKind::Ctx => line,
                                            });
                                        }
                                        rows = rows.child(pre);
                                    }
                                }
                                col = col.child(rows);
                            }
                        }
                        if tasks::is_task(info) {
                            let (said, warn, label, busy, failed): (String, bool, &str, bool, Option<String>) = match &r.finish {
                                Finish::Idle => ("Done with it? Finishing ends its sessions and removes the worktree and its branch.".into(), false, "Finish task…", false, None),
                                Finish::Armed { warn, said, .. } => (said.clone(), !warn.is_empty(), if warn.is_empty() { "Finish task" } else { "Delete the work and finish" }, false, None),
                                Finish::Busy => ("Finishing…".into(), false, "Finishing…", true, None),
                                Finish::Failed(e) => ("Done with it? Finishing ends its sessions and removes the worktree and its branch.".into(), false, "Try again", false, Some(e.clone())),
                            };
                            let armed = matches!(r.finish, Finish::Armed { .. });
                            col = col.child(
                                div()
                                    .id("task-finish")
                                    .role(Role::Group)
                                    .aria_label("Finish task")
                                    .mt(px(12.0))
                                    .p(px(12.0))
                                    .rounded(px(8.0))
                                    .border_1()
                                    .border_color(if warn { rgb(chrome::mix(ui.danger, 0.55, ui.border)) } else { rgb(ui.border) })
                                    .when(warn, |d| d.bg(alpha(ui.danger, 0.07)))
                                    .flex()
                                    .flex_col()
                                    .gap(px(10.0))
                                    .child(div().child(said))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(10.0))
                                            .child(button("task-finish-go".into(), label.into(), armed.then_some(if warn { ui.danger } else { accent })).when(!busy, |d| d.on_click(cx.listener(|ws, _e, _w, cx| ws.task_finish(cx)))))
                                            .when(armed, |d| {
                                                d.child(button("task-finish-cancel".into(), "Cancel".into(), None).on_click(cx.listener(|ws, _e, _w, cx| {
                                                    if let Some(TaskPage::Review(r)) = ws.task.as_mut() {
                                                        r.finish = Finish::Idle;
                                                    }
                                                    cx.notify();
                                                })))
                                            })
                                            .children(failed.map(|e| div().text_color(rgb(ui.danger)).child(e))),
                                    ),
                            );
                        }
                    }
                }
                (format!("Changes in {}", r.title), col.into_any_element())
            }
        };
        div()
            .id("task-page")
            .font_family(ui_font(&self.theme))
            .role(Role::Dialog)
            .aria_label(SharedString::from(title.clone()))
            .size_full()
            .flex()
            .flex_col()
            .bg(alpha(bg, 0.97))
            .text_color(rgb(fg))
            .text_size(px(13.0))
            .px(px(28.0))
            .py(px(16.0))
            .gap(px(14.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(div().flex_1().text_size(px(20.0)).child(title))
                    .child(div().id("task-close").role(Role::Button).aria_label("Close (Esc)").px(px(8.0)).cursor_pointer().child("×").on_click(cx.listener(|ws, _e, _w, cx| ws.close_task(cx)))),
            )
            .child(div().id("task-body").flex_1().min_h_0().overflow_y_scroll().child(body))
            .into_any_element()
    }
}
