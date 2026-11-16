//! Workspace root: title bar · resizable sidebar | center (request over response) · status bar.
//! Owns the library state machine and editor entities; the request pane renders
//! from `request_pane.rs` (same `Workspace` type, split for file size).

mod request_pane;

use std::collections::HashSet;

use gpui_kit::assets::IconName;
use gpui_kit::component::theme::ThemeMode;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, TitleBar,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{EditorState, Input, InputEvent, InputState, TextareaState},
    resizable::{ResizablePanelEvent, ResizableState, h_resizable, resizable_panel, v_resizable},
    scroll::ScrollableElement as _,
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use sseva::core::library::{Folder, Library, RequestDoc};
use sseva::core::settings::{Settings, ThemeChoice};

/// Inline rename target in the sidebar (folder row or a doc inside it).
pub(crate) struct RenameState {
    folder_id: String,
    /// `None` = renaming the folder itself.
    doc_id: Option<String>,
    input: Entity<InputState>,
}

pub struct Workspace {
    pub(crate) request_tab: usize,
    pub(crate) response_tab: usize,
    pub(crate) dark: bool,
    pub(crate) settings: Settings,
    pub(crate) library: Library,
    /// `(folder_id, doc_id)` of the doc loaded into the request pane.
    pub(crate) selected: Option<(String, String)>,
    pub(crate) expanded: HashSet<String>,
    pub(crate) renaming: Option<RenameState>,
    pub(crate) host_input: Entity<InputState>,
    pub(crate) model_input: Entity<InputState>,
    pub(crate) auth_input: Entity<InputState>,
    /// Whether the API key input currently shows plaintext (never persisted).
    pub(crate) auth_visible: bool,
    // Params form inputs (always alive; values set on selection change).
    pub(crate) temperature_input: Entity<InputState>,
    pub(crate) top_p_input: Entity<InputState>,
    pub(crate) max_tokens_input: Entity<InputState>,
    pub(crate) stop_input: Entity<InputState>,
    // Per-row editor entities, index-aligned with the selected doc; rebuilt on
    // selection change, structural edits, and tab entry (see request_pane.rs).
    pub(crate) message_rows: Vec<Entity<TextareaState>>,
    pub(crate) header_rows: Vec<(Entity<InputState>, Entity<InputState>)>,
    pub(crate) raw_json_editor: Entity<EditorState>,
    pub(crate) raw_json_error: Option<String>,
    /// True for ~1.2s after Copy-as-cURL (icon flash feedback).
    pub(crate) copied_curl: bool,
    /// sidebar | center split (horizontal).
    main_split: Entity<ResizableState>,
    /// request | response split (vertical).
    center_split: Entity<ResizableState>,
}

impl Workspace {
    pub fn new(settings: Settings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let main_split = cx.new(|_| ResizableState::default());
        let center_split = cx.new(|_| ResizableState::default());

        // Persist split positions as they are dragged (write-through; tiny file).
        cx.subscribe(&main_split, |this, _, event: &ResizablePanelEvent, cx| {
            if matches!(event, ResizablePanelEvent::Resized)
                && let Some(w) = this.main_split.read(cx).sizes().first()
            {
                this.settings.sidebar_width = w.as_f32();
                this.settings.save();
            }
        })
        .detach();

        cx.subscribe(&center_split, |this, _, event: &ResizablePanelEvent, cx| {
            if matches!(event, ResizablePanelEvent::Resized)
                && let Some(h) = this.center_split.read(cx).sizes().first()
            {
                this.settings.request_height = h.as_f32();
                this.settings.save();
            }
        })
        .detach();

        let host_input = cx.new(|cx| InputState::new(window, cx).placeholder("https://host"));
        let model_input = cx.new(|cx| InputState::new(window, cx).placeholder("model"));
        let auth_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("API key")
                .masked(true)
        });

        // Write-through: connection-row edits land in the selected doc + library.json.
        for input in [&host_input, &model_input, &auth_input] {
            cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && this.apply_conn_edits(cx) {
                    this.library.save();
                }
            })
            .detach();
        }

        // Params form inputs (validate → inline error styling; unparseable text
        // never lands in the doc). Write-through like the connection row.
        let temperature_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("default")
                .validate(request_pane::valid_f64)
        });
        let top_p_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("default")
                .validate(request_pane::valid_f64)
        });
        let max_tokens_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("default")
                .validate(request_pane::valid_u64)
        });
        let stop_input = cx.new(|cx| InputState::new(window, cx).placeholder("a, b"));
        for input in [
            &temperature_input,
            &top_p_input,
            &max_tokens_input,
            &stop_input,
        ] {
            cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && this.apply_params_edits(cx) {
                    this.library.save();
                }
            })
            .detach();
        }

        // Raw JSON editor (JSON highlighting; live parse → form fields).
        let raw_json_editor = cx.new(|cx| EditorState::new(window, cx).language("json"));
        cx.subscribe(&raw_json_editor, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.handle_raw_change(cx);
            }
        })
        .detach();

        let library = Library::load();
        let expanded = library.folders.iter().map(|f| f.id.clone()).collect();
        // Open the first saved doc, if any.
        let selected = library
            .folders
            .iter()
            .find_map(|f| f.requests.first().map(|d| (f.id.clone(), d.id.clone())));

        let mut this = Self {
            request_tab: 0,
            response_tab: 0,
            dark: cx.theme().mode.is_dark(),
            settings,
            library,
            selected,
            expanded,
            renaming: None,
            host_input,
            model_input,
            auth_input,
            auth_visible: false,
            temperature_input,
            top_p_input,
            max_tokens_input,
            stop_input,
            message_rows: Vec::new(),
            header_rows: Vec::new(),
            raw_json_editor,
            raw_json_error: None,
            copied_curl: false,
            main_split,
            center_split,
        };
        this.sync_all_editors(window, cx);
        this
    }

    // ---- library state ---------------------------------------------------

    pub(crate) fn selected_doc(&self) -> Option<&RequestDoc> {
        let (fid, did) = self.selected.as_ref()?;
        self.library.doc(fid, did)
    }

    pub(crate) fn apply_conn_edits(&mut self, cx: &Context<Self>) -> bool {
        let Some((fid, did)) = self.selected.clone() else {
            return false;
        };
        let host = self.host_input.read(cx).value().to_string();
        let model = self.model_input.read(cx).value().to_string();
        let auth = self.auth_input.read(cx).value().to_string();
        let Some(doc) = self.library.doc_mut(&fid, &did) else {
            return false;
        };
        doc.host = host;
        doc.model = model;
        doc.auth = auth;
        true
    }

    /// Apply a picked vendor preset to the host input and persist it.
    pub(crate) fn set_host(&mut self, host: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.host_input
            .update(cx, |s, cx| s.set_value(host.to_string(), window, cx));
        if self.apply_conn_edits(cx) {
            self.library.save();
        }
        cx.notify();
    }

    pub(crate) fn toggle_auth_visible(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.auth_visible = !self.auth_visible;
        self.auth_input
            .update(cx, |s, cx| s.set_masked(!self.auth_visible, window, cx));
        cx.notify();
    }

    fn select_doc(
        &mut self,
        folder_id: &str,
        doc_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.library.doc(folder_id, doc_id).is_some() {
            self.selected = Some((folder_id.into(), doc_id.into()));
            self.sync_all_editors(window, cx);
            cx.notify();
        }
    }

    fn toggle_folder(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.expanded.remove(id) {
            self.expanded.insert(id.to_string());
        }
        cx.notify();
    }

    fn add_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = Folder::new("New folder");
        self.expanded.insert(folder.id.clone());
        let fid = folder.id.clone();
        self.library.folders.push(folder);
        self.library.save();
        self.start_rename(&fid, None, window, cx);
    }

    /// New request: into the last folder, creating a first folder if the library is empty.
    fn new_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder_id = match self.library.folders.last() {
            Some(folder) => folder.id.clone(),
            None => {
                let folder = Folder::new("Requests");
                let id = folder.id.clone();
                self.expanded.insert(id.clone());
                self.library.folders.push(folder);
                id
            }
        };
        self.add_request(&folder_id, window, cx);
    }

    fn add_request(&mut self, folder_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let doc = RequestDoc::new("New request");
        let doc_id = doc.id.clone();
        if let Some(folder) = self.library.folder_mut(folder_id) {
            folder.requests.push(doc);
            self.expanded.insert(folder_id.to_string());
            self.selected = Some((folder_id.to_string(), doc_id.clone()));
            self.sync_all_editors(window, cx);
            self.library.save();
            self.start_rename(folder_id, Some(&doc_id), window, cx);
        }
        cx.notify();
    }

    fn delete_folder(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.library.delete_folder(id) {
            if self.selected.as_ref().is_some_and(|(f, _)| f == id) {
                self.selected = None;
                self.sync_all_editors(window, cx);
            }
            if self.renaming.as_ref().is_some_and(|r| r.folder_id == id) {
                self.renaming = None;
            }
            self.library.save();
            cx.notify();
        }
    }

    fn delete_doc(
        &mut self,
        folder_id: &str,
        doc_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.library.delete_doc(folder_id, doc_id) {
            if self
                .selected
                .as_ref()
                .is_some_and(|(f, d)| f == folder_id && d == doc_id)
            {
                self.selected = None;
                self.sync_all_editors(window, cx);
            }
            if self
                .renaming
                .as_ref()
                .is_some_and(|r| r.folder_id == folder_id && r.doc_id.as_deref() == Some(doc_id))
            {
                self.renaming = None;
            }
            self.library.save();
            cx.notify();
        }
    }

    fn start_rename(
        &mut self,
        folder_id: &str,
        doc_id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = doc_id
            .and_then(|did| self.library.doc(folder_id, did).map(|d| d.name.clone()))
            .or_else(|| self.library.folder(folder_id).map(|f| f.name.clone()))
            .unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(current));
        cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } | InputEvent::Blur => this.commit_rename(cx),
            _ => {}
        })
        .detach();
        input.update(cx, |s, cx| s.focus(window, cx));
        self.renaming = Some(RenameState {
            folder_id: folder_id.to_string(),
            doc_id: doc_id.map(str::to_string),
            input,
        });
        cx.notify();
    }

    /// Enter or click-away commits; empty name cancels.
    fn commit_rename(&mut self, cx: &mut Context<Self>) {
        let Some(rename) = self.renaming.take() else {
            return;
        };
        let name = rename.input.read(cx).value().to_string();
        let name = name.trim();
        if !name.is_empty() {
            match rename.doc_id.as_deref() {
                None => {
                    if let Some(folder) = self.library.folder_mut(&rename.folder_id) {
                        folder.name = name.to_string();
                    }
                }
                Some(did) => {
                    if let Some(doc) = self.library.doc_mut(&rename.folder_id, did) {
                        doc.name = name.to_string();
                    }
                }
            }
            self.library.save();
        }
        cx.notify();
    }

    // ---- title bar -------------------------------------------------------

    fn render_title_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        TitleBar::new()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().size(px(10.)).rounded(px(2.)).bg(cx.theme().primary))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("sseva"),
                    ),
            )
            .child(
                h_flex().flex_1().justify_end().gap_2().child(
                    Button::new("theme-toggle")
                        .ghost()
                        .icon(if self.dark {
                            IconName::Sun
                        } else {
                            IconName::Moon
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_theme(window, cx);
                        })),
                ),
            )
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = if cx.theme().mode.is_dark() {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        super::theme::set(next, Some(window), cx);
        self.dark = next.is_dark();
        self.settings.theme = match next {
            ThemeMode::Light => ThemeChoice::Light,
            ThemeMode::Dark => ThemeChoice::Dark,
        };
        self.settings.save();
        cx.notify();
    }

    // ---- sidebar (custom: kit Sidebar enforces its own 255px width) ------

    fn sidebar_folder_row(&mut self, folder: &Folder, cx: &mut Context<Self>) -> impl IntoElement {
        let fid = folder.id.clone();
        let open = self.expanded.contains(&fid);
        let renaming = self
            .renaming
            .as_ref()
            .is_some_and(|r| r.folder_id == fid && r.doc_id.is_none());
        let rename_input = self.renaming.as_ref().map(|r| r.input.clone());
        let hover_bg = cx.theme().secondary;

        // Clickable label area (kept separate from the action buttons so their
        // clicks never leak into the toggle/rename handler).
        let mut label = h_flex()
            .id(SharedString::from(format!("folder-label-{}", fid)))
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_1()
            .child(Icon::new(if open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            }));
        if renaming {
            label = label.child(
                Input::new(&rename_input.unwrap())
                    .text_size(px(13.))
                    .flex_1()
                    .min_w_0(),
            );
        } else {
            let f = fid.clone();
            label = label
                .cursor_pointer()
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if let ClickEvent::Mouse(mouse) = event
                        && mouse.up.click_count >= 2
                    {
                        this.start_rename(&f, None, window, cx);
                    } else {
                        this.toggle_folder(&f, cx);
                    }
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(folder.name.clone()),
                );
        }

        h_flex()
            .id(SharedString::from(format!("folder-row-{}", fid)))
            .items_center()
            .gap_1()
            .mx_2()
            .mt_1()
            .px_2()
            .py_1()
            .rounded(px(6.))
            .text_size(px(13.))
            .text_color(cx.theme().foreground)
            .hover(|style| style.bg(hover_bg))
            .child(label)
            .when(!renaming, |row| {
                let f = fid.clone();
                row.child(
                    Button::new(SharedString::from(format!("folder-add-{}", fid)))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Plus)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.add_request(&f, window, cx);
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("folder-del-{}", fid)))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Trash)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let f = fid.clone();
                            this.delete_folder(&f, window, cx);
                        })),
                )
            })
    }

    fn sidebar_doc_row(
        &mut self,
        folder_id: &str,
        doc: &RequestDoc,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let fid = folder_id.to_string();
        let did = doc.id.clone();
        let active = self
            .selected
            .as_ref()
            .is_some_and(|(f, d)| f == &fid && d == &did);
        let renaming = self
            .renaming
            .as_ref()
            .is_some_and(|r| r.folder_id == fid && r.doc_id.as_deref() == Some(did.as_str()));
        let rename_input = self.renaming.as_ref().map(|r| r.input.clone());
        let hover_bg = cx.theme().secondary;

        let mut label = h_flex()
            .id(SharedString::from(format!("doc-label-{}", did)))
            .flex_1()
            .min_w_0()
            .items_center();
        if renaming {
            label = label.child(
                Input::new(&rename_input.unwrap())
                    .text_size(px(13.))
                    .flex_1()
                    .min_w_0(),
            );
        } else {
            let (f, d) = (fid.clone(), did.clone());
            label = label
                .cursor_pointer()
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if let ClickEvent::Mouse(mouse) = event
                        && mouse.up.click_count >= 2
                    {
                        this.start_rename(&f, Some(&d), window, cx);
                    } else {
                        this.select_doc(&f, &d, window, cx);
                    }
                }))
                .child(div().flex_1().min_w_0().truncate().child(doc.name.clone()));
        }

        h_flex()
            .id(SharedString::from(format!("doc-row-{}", did)))
            .items_center()
            .gap_1()
            .mx_2()
            .px_2()
            .py_1()
            .pl_6()
            .rounded(px(6.))
            .text_size(px(13.))
            .text_color(if active {
                cx.theme().foreground
            } else {
                cx.theme().muted_foreground
            })
            .when(active, |row| row.bg(cx.theme().selection))
            .when(!active, |row| row.hover(|style| style.bg(hover_bg)))
            .child(label)
            .when(!renaming, |row| {
                let (f, d) = (fid.clone(), did.clone());
                row.child(
                    Button::new(SharedString::from(format!("doc-del-{}", did)))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Trash)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.delete_doc(&f, &d, window, cx);
                        })),
                )
            })
    }

    fn render_sidebar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut sidebar = v_flex()
            .h_full()
            .w_full()
            .min_h_0()
            .bg(cx.theme().sidebar)
            .border_r_1()
            .border_color(cx.theme().sidebar_border)
            .overflow_y_scrollbar()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .pt_4()
                    .pb_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("Requests"),
                    )
                    .child(
                        Button::new("new-folder")
                            .ghost()
                            .xsmall()
                            .icon(IconName::FolderPlus)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.add_folder(window, cx);
                            })),
                    ),
            );

        let folders = self.library.folders.clone();
        for folder in &folders {
            sidebar = sidebar.child(self.sidebar_folder_row(folder, cx));
            if self.expanded.contains(&folder.id) {
                for doc in &folder.requests {
                    sidebar = sidebar.child(self.sidebar_doc_row(&folder.id, doc, cx));
                }
            }
        }
        sidebar
    }

    // ---- response pane ---------------------------------------------------

    fn render_response_pane(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .min_h_0()
            .min_w_0()
            .child(
                TabBar::new("response-tabs")
                    .selected_index(self.response_tab)
                    .on_click(cx.listener(|this, index: &usize, _, cx| {
                        this.response_tab = *index;
                        cx.notify();
                    }))
                    .child(Tab::new().label("Stream"))
                    .child(Tab::new().label("Timeline"))
                    .child(Tab::new().label("Raw"))
                    .child(Tab::new().label("Metrics")),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(Icon::new(IconName::Radio).text_color(cx.theme().muted_foreground))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("no run yet"),
                    ),
            )
    }

    // ---- status bar ------------------------------------------------------

    fn render_status_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        h_flex()
            .items_center()
            .gap_2()
            .px_3()
            .h(px(26.))
            .flex_shrink_0()
            .border_t_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().status_bar)
            .child(div().size(px(6.)).rounded_full().bg(cx.theme().success))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("ready"),
            )
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let main_split = self.main_split.clone();
        let center_split = self.center_split.clone();
        let sidebar_width = px(self.settings.sidebar_width);
        let request_height = px(self.settings.request_height);

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.render_title_bar(cx))
            .child(
                div().flex_1().min_h_0().child(
                    h_resizable("main-split")
                        .with_state(&main_split)
                        .child(
                            resizable_panel()
                                .size(sidebar_width)
                                .size_range(px(180.)..px(480.))
                                .fixed()
                                .child(self.render_sidebar(cx)),
                        )
                        .child(
                            resizable_panel().child(
                                v_resizable("center-split")
                                    .with_state(&center_split)
                                    .child(
                                        resizable_panel()
                                            .size(request_height)
                                            .size_range(px(200.)..px(900.))
                                            .fixed()
                                            .child(self.render_request_pane(cx)),
                                    )
                                    .child(resizable_panel().child(self.render_response_pane(cx))),
                            ),
                        ),
                ),
            )
            .child(self.render_status_bar(cx))
    }
}
