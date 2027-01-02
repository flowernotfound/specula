//! The architecture diagram view: the components of the open folder and their dependencies, drawn
//! left to right from callers to callees.

mod draw;
mod graph;
mod layout;
mod load;
#[cfg(test)]
mod tests;
mod texts;
mod viewport;

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

pub use architecture::Scope;
use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext as _, Bounds, Context, DispatchPhase, Entity, FocusHandle, InteractiveElement,
    IntoElement, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, PinchEvent, Pixels, Render, ScrollEvent, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, actions, canvas, div, px,
};
use ui::assets::{Icon, icon};
use ui::context_menu::{ContextMenu, ContextMenuEvent, MenuEntry};
use ui::settings::{Language, language};
use ui::theme::Theme;
use ui::tooltip::TextTooltip;

use crate::graph::Graph;
use crate::layout::{Arrangement, Point, Size};
use crate::load::{Analyzed, Loader};
use crate::texts::{Texts, texts};
use crate::viewport::Viewport;

const KEY_CONTEXT: &str = "ArchitectureView";
const PROGRESS_DELAY: Duration = Duration::from_millis(200);
const DRAG_DISTANCE: f32 = 3.0;
const ZOOM_STEP: f32 = 1.2;
const SCROLL_PER_DOUBLING: f32 = 200.0;
const SCROLL_LINE_PX: f32 = 20.0;
const LISTED_UNREADABLE: usize = 10;
const BAR_HEIGHT_PX: f32 = 32.0;
const BUTTON_HEIGHT_PX: f32 = 24.0;
const ICON_SIZE_PX: f32 = 14.0;
const FONT_SIZE_PX: f32 = 12.0;
const ZOOM_LABEL_WIDTH_PX: f32 = 40.0;
const LEGEND_SAMPLE_WIDTH_PX: f32 = 16.0;

type Arranger = fn(&[Size], &[(usize, usize)]) -> Result<Arrangement, String>;

actions!(
    specula,
    [
        DiagramZoomIn,
        DiagramZoomOut,
        DiagramResetZoom,
        DiagramClearSelection
    ]
);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-=", DiagramZoomIn, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd--", DiagramZoomOut, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-0", DiagramResetZoom, Some(KEY_CONTEXT)),
        KeyBinding::new("escape", DiagramClearSelection, Some(KEY_CONTEXT)),
    ]);
}

/// Which diagram and which part of it a view shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    /// `None` shows the first diagram.
    pub scope: Option<Scope>,
    /// The directory to show, relative to the folder and empty for the folder itself: where
    /// Terraform runs, that of a template, that of a task definition without a Terraform root, or
    /// that of the module of a program.
    /// What is directly connected to it is shown too. `None` shows every directory.
    pub directory: Option<PathBuf>,
}

pub struct ArchitectureView {
    folder: PathBuf,
    focus_handle: FocusHandle,
    wanted: Selection,
    state: State,
    loader: Option<Loader>,
    arranger: Arranger,
    slow: bool,
    load_task: Option<Task<()>>,
    progress_task: Option<Task<()>>,
    menu: Option<Menu>,
    environment_button: Rc<Cell<Bounds<Pixels>>>,
    directory_button: Rc<Cell<Bounds<Pixels>>>,
    press: Option<Press>,
    area: Bounds<Pixels>,
}

enum State {
    Unstarted,
    Loading,
    Failed,
    Loaded(Box<Loaded>),
}

struct Loaded {
    analyzed: Analyzed,
    diagram: usize,
    directory: Option<PathBuf>,
    stage: Stage,
}

enum Stage {
    Unarranged,
    Arranging { _task: Task<()> },
    Failed,
    Shown(Box<Shown>),
}

struct Shown {
    /// The language of the details of the components.
    language: Language,
    graph: Rc<Graph>,
    arrangement: Rc<Arrangement>,
    truncated: Rc<[bool]>,
    selected: Option<usize>,
    /// `None` until the size of the area is known.
    viewport: Option<Viewport>,
}

#[derive(Clone, Copy)]
enum Choice {
    /// An index into `Analyzed::diagrams`.
    Environment(usize),
    /// An index into the directories of the diagram, or all of them.
    Directory(Option<usize>),
}

struct Menu {
    view: Entity<ContextMenu<Choice>>,
    _subscription: Subscription,
}

#[derive(Clone, Copy)]
struct Press {
    start: gpui::Point<Pixels>,
    last: gpui::Point<Pixels>,
    dragging: bool,
}

fn moved_far(from: gpui::Point<Pixels>, to: gpui::Point<Pixels>) -> bool {
    let delta = to - from;
    f32::from(delta.x).hypot(f32::from(delta.y)) >= DRAG_DISTANCE
}

fn directory_label(directory: &Path) -> String {
    if directory.as_os_str().is_empty() {
        ".".to_string()
    } else {
        directory.display().to_string()
    }
}

fn scope_label(scope: &Scope, texts: &Texts) -> String {
    match scope {
        Scope::Code => texts.code.to_string(),
        Scope::Environment(environment) => environment
            .clone()
            .unwrap_or_else(|| texts.no_environment.to_string()),
    }
}

fn unreadable_list(paths: &[PathBuf], texts: &Texts) -> String {
    let mut lines: Vec<String> = paths
        .iter()
        .take(LISTED_UNREADABLE)
        .map(|path| path.display().to_string())
        .collect();
    if paths.len() > LISTED_UNREADABLE {
        lines.push((texts.more_files)(paths.len() - LISTED_UNREADABLE));
    }
    lines.join("\n")
}

impl ArchitectureView {
    /// The folder is read and analyzed when the view is first drawn.
    pub fn new(folder: PathBuf, selection: Selection, cx: &mut Context<Self>) -> Self {
        let loader = Box::new(load::analyze_folder);
        Self::with_steps(folder, selection, loader, layout::arrange, cx)
    }

    fn with_steps(
        folder: PathBuf,
        selection: Selection,
        loader: Loader,
        arranger: Arranger,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            folder,
            focus_handle: cx.focus_handle(),
            wanted: selection,
            state: State::Unstarted,
            loader: Some(loader),
            arranger,
            slow: false,
            load_task: None,
            progress_task: None,
            menu: None,
            environment_button: Rc::default(),
            directory_button: Rc::default(),
            press: None,
            area: Bounds::default(),
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    /// What to save for restoring the view. Before the analysis ends, this is the selection the
    /// view was created with.
    pub fn selection(&self) -> Selection {
        let State::Loaded(loaded) = &self.state else {
            return self.wanted.clone();
        };
        match loaded.analyzed.diagrams.get(loaded.diagram) {
            Some(diagram) => Selection {
                scope: Some(diagram.scope.clone()),
                directory: loaded.directory.clone(),
            },
            None => self.wanted.clone(),
        }
    }

    fn start_loading(&mut self, cx: &mut Context<Self>) {
        let Some(loader) = self.loader.take() else {
            return;
        };
        self.state = State::Loading;
        let folder = self.folder.clone();
        let receiver = load::on_thread("architecture-analysis", move || loader(&folder));
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let analyzed = receiver.recv().await;
            this.update(cx, |this, cx| {
                match analyzed {
                    Ok(analyzed) => this.show_analyzed(analyzed),
                    Err(_) => this.state = State::Failed,
                }
                cx.notify();
            })
            .ok();
        }));
        self.progress_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PROGRESS_DELAY).await;
            this.update(cx, |this, cx| {
                this.slow = true;
                cx.notify();
            })
            .ok();
        }));
    }

    fn show_analyzed(&mut self, analyzed: Analyzed) {
        let found = self.wanted.scope.as_ref().and_then(|wanted| {
            analyzed
                .diagrams
                .iter()
                .position(|diagram| &diagram.scope == wanted)
        });
        let gone = self.wanted.scope.is_some() && found.is_none();
        let diagram = found.unwrap_or(0);
        let directory = self.wanted.directory.clone().filter(|wanted| {
            !gone
                && analyzed.diagrams.get(diagram).is_some_and(|diagram| {
                    diagram
                        .components
                        .iter()
                        .any(|component| component.root.as_ref() == Some(wanted))
                })
        });
        self.state = State::Loaded(Box::new(Loaded {
            analyzed,
            diagram,
            directory,
            stage: Stage::Unarranged,
        }));
    }

    fn arrange(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let State::Loaded(loaded) = &mut self.state else {
            return;
        };
        let language = language(cx);
        if matches!(&loaded.stage, Stage::Shown(shown) if shown.language != language) {
            loaded.stage = Stage::Unarranged;
        }
        if !matches!(loaded.stage, Stage::Unarranged) {
            return;
        }
        let Some(diagram) = loaded.analyzed.diagrams.get(loaded.diagram) else {
            return;
        };
        let texts = texts::texts_for(language);
        let graph = graph::build(diagram, loaded.directory.as_deref(), texts);
        let (sizes, truncated): (Vec<Size>, Vec<bool>) = graph
            .nodes
            .iter()
            .map(|node| {
                let measured = draw::measure(node, window);
                (measured.size, measured.truncated)
            })
            .unzip();
        let edges: Vec<(usize, usize)> = graph
            .edges
            .iter()
            .map(|edge| (edge.from, edge.to))
            .collect();
        let arranger = self.arranger;
        let receiver = load::on_thread("architecture-layout", move || arranger(&sizes, &edges));
        let task = cx.spawn(async move |this, cx| {
            let arrangement = receiver.recv().await;
            this.update(cx, |this, cx| {
                let State::Loaded(loaded) = &mut this.state else {
                    return;
                };
                loaded.stage = match arrangement {
                    Ok(Ok(arrangement)) => Stage::Shown(Box::new(Shown {
                        language,
                        graph: Rc::new(graph),
                        arrangement: Rc::new(arrangement),
                        truncated: truncated.into(),
                        selected: None,
                        viewport: None,
                    })),
                    Ok(Err(error)) => {
                        log::error!("failed to arrange the diagram: {error}");
                        Stage::Failed
                    }
                    Err(_) => Stage::Failed,
                };
                this.progress_task = None;
                this.slow = false;
                cx.notify();
            })
            .ok();
        });
        loaded.stage = Stage::Arranging { _task: task };
    }

    fn shown(&self) -> Option<&Shown> {
        match &self.state {
            State::Loaded(loaded) => match &loaded.stage {
                Stage::Shown(shown) => Some(shown),
                _ => None,
            },
            _ => None,
        }
    }

    fn shown_mut(&mut self) -> Option<&mut Shown> {
        match &mut self.state {
            State::Loaded(loaded) => match &mut loaded.stage {
                Stage::Shown(shown) => Some(shown),
                _ => None,
            },
            _ => None,
        }
    }

    fn area_size(&self) -> Size {
        Size {
            width: f32::from(self.area.size.width),
            height: f32::from(self.area.size.height),
        }
    }

    fn in_area(&self, position: gpui::Point<Pixels>) -> Point {
        let relative = position - self.area.origin;
        Point {
            x: f32::from(relative.x),
            y: f32::from(relative.y),
        }
    }

    fn change_viewport(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(Viewport, Size, Size) -> Viewport,
    ) {
        let area = self.area_size();
        let Some(shown) = self.shown_mut() else {
            return;
        };
        let size = shown.arrangement.size;
        if let Some(viewport) = shown.viewport {
            shown.viewport = Some(change(viewport, size, area));
            cx.notify();
        }
    }

    fn zoom_by(&mut self, factor: f32, anchor: Point, cx: &mut Context<Self>) {
        self.change_viewport(cx, |viewport, diagram, area| {
            viewport.zoomed(viewport.zoom * factor, anchor, diagram, area)
        });
    }

    fn zoom_at_center(&mut self, factor: f32, cx: &mut Context<Self>) {
        let area = self.area_size();
        let center = Point {
            x: area.width / 2.0,
            y: area.height / 2.0,
        };
        self.zoom_by(factor, center, cx);
    }

    fn pan(&mut self, delta: gpui::Point<Pixels>, cx: &mut Context<Self>) {
        let delta = Point {
            x: f32::from(delta.x),
            y: f32::from(delta.y),
        };
        self.change_viewport(cx, |viewport, diagram, area| {
            viewport.panned(delta, diagram, area)
        });
    }

    fn select(&mut self, selected: Option<usize>, cx: &mut Context<Self>) {
        if let Some(shown) = self.shown_mut() {
            shown.selected = selected;
            cx.notify();
        }
    }

    fn component_at(&self, position: gpui::Point<Pixels>) -> Option<usize> {
        let shown = self.shown()?;
        let point = shown.viewport?.to_diagram(self.in_area(position));
        shown
            .arrangement
            .rects
            .iter()
            .position(|rect| rect.contains(point))
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        self.press = Some(Press {
            start: event.position,
            last: event.position,
            dragging: false,
        });
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(mut press) = self.press else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.press = None;
            return;
        }
        press.dragging |= moved_far(press.start, event.position);
        if press.dragging {
            self.pan(event.position - press.last, cx);
            press.last = event.position;
        }
        self.press = Some(press);
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        let Some(press) = self.press.take() else {
            return;
        };
        let clicked = !press.dragging && !moved_far(press.start, event.position);
        if clicked && self.area.contains(&event.position) {
            let selected = self.component_at(event.position);
            self.select(selected, cx);
        }
    }

    fn scroll(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(SCROLL_LINE_PX));
        if event.modifiers.platform {
            let factor = (f32::from(delta.y) / SCROLL_PER_DOUBLING).exp2();
            self.zoom_by(factor, self.in_area(event.position), cx);
        } else {
            self.pan(delta, cx);
        }
    }

    fn pinch(&mut self, event: &PinchEvent, cx: &mut Context<Self>) {
        let factor = (1.0 + event.delta).max(0.0);
        self.zoom_by(factor, self.in_area(event.position), cx);
    }

    fn open_menu(
        &mut self,
        id: &'static str,
        position: gpui::Point<Pixels>,
        entries: Vec<MenuEntry<Choice>>,
        current: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view =
            cx.new(|cx| ContextMenu::new(id, position, entries, window, cx).checked(current));
        let subscription = cx.subscribe(&view, |this, _, event, cx| {
            this.menu = None;
            if let ContextMenuEvent::Chosen(choice) = event {
                this.choose(*choice);
            }
            cx.notify();
        });
        self.menu = Some(Menu {
            view,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn choose(&mut self, choice: Choice) {
        let State::Loaded(loaded) = &mut self.state else {
            return;
        };
        let (diagram, directory) = match choice {
            Choice::Environment(diagram) if diagram == loaded.diagram => return,
            Choice::Environment(diagram) => (diagram, None),
            Choice::Directory(index) => {
                let directory = index.and_then(|index| {
                    let diagram = loaded.analyzed.diagrams.get(loaded.diagram)?;
                    let (directory, _) = graph::directories(diagram).into_iter().nth(index)?;
                    Some(directory)
                });
                (loaded.diagram, directory)
            }
        };
        if (diagram, &directory) != (loaded.diagram, &loaded.directory) {
            loaded.diagram = diagram;
            loaded.directory = directory;
            loaded.stage = Stage::Unarranged;
        }
    }

    fn open_environments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let State::Loaded(loaded) = &self.state else {
            return;
        };
        let texts = texts(cx);
        let entries = loaded
            .analyzed
            .diagrams
            .iter()
            .enumerate()
            .map(|(index, diagram)| MenuEntry::Named {
                label: scope_label(&diagram.scope, texts).into(),
                value: Choice::Environment(index),
            })
            .collect();
        let current = loaded.diagram;
        let position = self.environment_button.get().bottom_left();
        self.open_menu(
            "architecture-environments",
            position,
            entries,
            current,
            window,
            cx,
        );
    }

    fn open_directories(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let State::Loaded(loaded) = &self.state else {
            return;
        };
        let Some(diagram) = loaded.analyzed.diagrams.get(loaded.diagram) else {
            return;
        };
        let all = MenuEntry::Named {
            label: texts(cx).all_directories.into(),
            value: Choice::Directory(None),
        };
        let directories = graph::directories(diagram);
        let current = loaded
            .directory
            .as_ref()
            .and_then(|shown| {
                directories
                    .iter()
                    .position(|(directory, _)| directory == shown)
            })
            .map_or(0, |index| index + 1);
        let entries = std::iter::once(all)
            .chain(
                directories
                    .iter()
                    .enumerate()
                    .map(|(index, (directory, count))| MenuEntry::Named {
                        label: format!("{} ({count})", directory_label(directory)).into(),
                        value: Choice::Directory(Some(index)),
                    }),
            )
            .collect();
        let position = self.directory_button.get().bottom_left();
        self.open_menu(
            "architecture-directories",
            position,
            entries,
            current,
            window,
            cx,
        );
    }

    fn button(id: &'static str, theme: &Theme) -> gpui::Stateful<gpui::Div> {
        let hover = theme.surface.hover;
        div()
            .id(id)
            .debug_selector(|| id.into())
            .h(px(BUTTON_HEIGHT_PX))
            .px_2()
            .flex()
            .items_center()
            .gap_1()
            .rounded(px(theme.radius.medium))
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
    }

    fn icon_button(
        id: &'static str,
        shape: Icon,
        tooltip: &'static str,
        theme: &Theme,
    ) -> gpui::Stateful<gpui::Div> {
        Self::button(id, theme)
            .child(
                icon(shape)
                    .size(px(ICON_SIZE_PX))
                    .text_color(theme.text.muted),
            )
            .tooltip(move |_, cx| TextTooltip::build(tooltip.into(), cx))
    }

    fn picker(
        id: &'static str,
        label: String,
        placed: Rc<Cell<Bounds<Pixels>>>,
        theme: &Theme,
    ) -> gpui::Stateful<gpui::Div> {
        let selector = format!("{id}-label:{label}");
        Self::button(id, theme)
            .relative()
            .child(
                canvas(move |bounds, _, _| placed.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .child(
                div()
                    .debug_selector(move || selector)
                    .child(SharedString::from(label)),
            )
            .child(
                icon(Icon::ChevronDown)
                    .size(px(ICON_SIZE_PX))
                    .text_color(theme.text.muted),
            )
    }

    fn render_bar(
        &self,
        loaded: &Loaded,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let texts = texts(cx);
        let diagrams = &loaded.analyzed.diagrams;
        let diagram = diagrams.get(loaded.diagram);
        let environment = diagram.filter(|_| diagrams.len() > 1).map(|diagram| {
            let label = scope_label(&diagram.scope, texts);
            let placed = self.environment_button.clone();
            Self::picker("architecture-environment", label, placed, theme)
                .on_click(cx.listener(|this, _, window, cx| this.open_environments(window, cx)))
        });
        let directory = diagram
            .filter(|diagram| graph::directories(diagram).len() > 1)
            .map(|_| {
                let label = loaded
                    .directory
                    .as_deref()
                    .map_or_else(|| texts.all_directories.to_string(), directory_label);
                let placed = self.directory_button.clone();
                Self::picker("architecture-directory", label, placed, theme)
                    .on_click(cx.listener(|this, _, window, cx| this.open_directories(window, cx)))
            });
        let legend = self
            .shown()
            .is_some_and(|shown| {
                shown
                    .graph
                    .edges
                    .iter()
                    .any(|edge| edge.policy_or_name_only)
            })
            .then(|| {
                div()
                    .debug_selector(|| "architecture-legend".to_string())
                    .min_w_0()
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .overflow_hidden()
                    .text_color(theme.text.muted)
                    .child(
                        div()
                            .flex_none()
                            .w(px(LEGEND_SAMPLE_WIDTH_PX))
                            .border_t_1()
                            .border_dashed()
                            .border_color(theme.text.faint),
                    )
                    .child(div().min_w_0().truncate().child(texts.dashed_legend))
            });
        let unreadable = &loaded.analyzed.unreadable;
        let unreadable = (!unreadable.is_empty()).then(|| {
            let count = unreadable.len();
            let list: SharedString = unreadable_list(unreadable, texts).into();
            div()
                .id("architecture-unreadable")
                .debug_selector(move || format!("architecture-unreadable:{count}"))
                .flex_none()
                .whitespace_nowrap()
                .px_2()
                .text_color(theme.text.muted)
                .child((texts.unreadable)(count))
                .tooltip(move |_, cx| TextTooltip::build(list.clone(), cx))
        });
        let zoom = self
            .shown()
            .filter(|shown| !shown.graph.nodes.is_empty())
            .and_then(|shown| shown.viewport)
            .map(|viewport| (viewport.zoom * 100.0).round() as u32);
        let zooming = zoom.map(|percent| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .child(
                    Self::icon_button(
                        "architecture-zoom-out",
                        Icon::ZoomOut,
                        texts.zoom_out,
                        theme,
                    )
                    .on_click(
                        cx.listener(|this, _, _, cx| this.zoom_at_center(1.0 / ZOOM_STEP, cx)),
                    ),
                )
                .child(
                    div()
                        .debug_selector(move || format!("architecture-zoom:{percent}"))
                        .min_w(px(ZOOM_LABEL_WIDTH_PX))
                        .text_center()
                        .child(format!("{percent}%")),
                )
                .child(
                    Self::icon_button("architecture-zoom-in", Icon::ZoomIn, texts.zoom_in, theme)
                        .on_click(cx.listener(|this, _, _, cx| this.zoom_at_center(ZOOM_STEP, cx))),
                )
                .child(
                    Self::icon_button("architecture-fit", Icon::Maximize, texts.fit_all, theme)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.change_viewport(cx, |_, diagram, area| {
                                Viewport::fit_all(diagram, area)
                            })
                        })),
                )
        });
        div()
            .h(px(BAR_HEIGHT_PX))
            .flex_none()
            .px_2()
            .flex()
            .items_center()
            .gap_1()
            .bg(theme.surface.panel)
            .border_b_1()
            .border_color(theme.border.subtle)
            .text_size(px(FONT_SIZE_PX))
            .text_color(theme.text.primary)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(environment)
                    .children(directory),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_1()
                    .overflow_hidden()
                    .children(legend)
                    .children(unreadable)
                    .children(zooming),
            )
    }

    fn render_diagram(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let texts = texts(cx);
        let view = cx.entity();
        let pointer_view = view.clone();
        div()
            .id("architecture-diagram")
            .debug_selector(|| "architecture-diagram".to_string())
            .flex_1()
            .w_full()
            .min_h(px(0.0))
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event, window, cx| this.mouse_down(event, window, cx)),
            )
            .on_scroll(cx.listener(|this, event, _, cx| this.scroll(event, cx)))
            .on_pinch(cx.listener(|this, event, _, cx| this.pinch(event, cx)))
            .child(
                canvas(
                    move |area, window, cx| {
                        let frame = view.update(cx, |view, _| view.frame(area, window));
                        frame.map(|frame| {
                            let scene = frame.scene(theme, texts);
                            let elements = draw::prepaint(&scene, area, window, cx);
                            (frame, elements)
                        })
                    },
                    move |area, prepared, window, cx| {
                        Self::follow_pointer(&pointer_view, window);
                        let Some((frame, elements)) = prepared else {
                            return;
                        };
                        draw::paint_edges(&frame.scene(theme, texts), area, window);
                        for mut element in elements {
                            element.paint(window, cx);
                        }
                    },
                )
                .size_full(),
            )
    }

    fn follow_pointer(view: &Entity<Self>, window: &mut Window) {
        let moved = view.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble {
                moved.update(cx, |view, cx| view.mouse_move(event, cx));
            }
        });
        let released = view.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                released.update(cx, |view, cx| view.mouse_up(event, cx));
            }
        });
    }

    fn frame(&mut self, area: Bounds<Pixels>, window: &mut Window) -> Option<Frame> {
        self.area = area;
        let size = self.area_size();
        let shown = self.shown_mut()?;
        let diagram = shown.arrangement.size;
        let viewport = match shown.viewport {
            Some(viewport) => viewport.clamped(diagram, size),
            None => {
                window.request_animation_frame();
                Viewport::initial(diagram, size)
            }
        };
        shown.viewport = Some(viewport);
        Some(Frame {
            graph: shown.graph.clone(),
            arrangement: shown.arrangement.clone(),
            truncated: shown.truncated.clone(),
            selected: shown.selected,
            viewport,
        })
    }

    fn message(id: &'static str, text: &'static str, theme: &Theme) -> impl IntoElement {
        div()
            .debug_selector(|| id.into())
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .px_4()
            .text_size(px(FONT_SIZE_PX))
            .text_color(theme.text.muted)
            .child(text)
    }
}

struct Frame {
    graph: Rc<Graph>,
    arrangement: Rc<Arrangement>,
    truncated: Rc<[bool]>,
    selected: Option<usize>,
    viewport: Viewport,
}

impl Frame {
    fn scene(&self, theme: Theme, texts: &'static Texts) -> draw::Scene<'_> {
        draw::Scene {
            graph: &self.graph,
            arrangement: &self.arrangement,
            truncated: &self.truncated,
            selected: self.selected,
            viewport: self.viewport,
            theme,
            texts,
        }
    }
}

impl Render for ArchitectureView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.start_loading(cx);
        self.arrange(window, cx);
        let theme = *Theme::of(cx);
        let texts = texts(cx);
        let root = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.surface.base)
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(
                cx.listener(|this, _: &DiagramZoomIn, _, cx| this.zoom_at_center(ZOOM_STEP, cx)),
            )
            .on_action(cx.listener(|this, _: &DiagramZoomOut, _, cx| {
                this.zoom_at_center(1.0 / ZOOM_STEP, cx)
            }))
            .on_action(cx.listener(|this, _: &DiagramResetZoom, _, cx| {
                this.change_viewport(cx, |_, diagram, area| Viewport::initial(diagram, area))
            }))
            .on_action(cx.listener(|this, _: &DiagramClearSelection, _, cx| {
                if this.shown().is_some_and(|shown| shown.selected.is_some()) {
                    this.select(None, cx);
                } else {
                    cx.propagate();
                }
            }));
        let progress = |root: gpui::Div| {
            root.when(self.slow, |root| {
                root.child(Self::message(
                    "architecture-analyzing",
                    texts.analyzing,
                    &theme,
                ))
            })
        };
        let failed = || Self::message("architecture-failed", texts.failed, &theme);
        let root = match &self.state {
            State::Unstarted | State::Loading => progress(root),
            State::Failed => root.child(failed()),
            State::Loaded(loaded) if !loaded.analyzed.has_sources => root.child(Self::message(
                "architecture-no-sources",
                texts.no_sources,
                &theme,
            )),
            State::Loaded(loaded) => {
                let root = root.child(self.render_bar(loaded, &theme, cx));
                let empty =
                    || Self::message("architecture-no-components", texts.no_components, &theme);
                match &loaded.stage {
                    _ if loaded.analyzed.diagrams.is_empty() => root.child(empty()),
                    Stage::Unarranged | Stage::Arranging { .. } => progress(root),
                    Stage::Failed => root.child(failed()),
                    Stage::Shown(shown) if shown.graph.nodes.is_empty() => root.child(empty()),
                    Stage::Shown(_) => root.child(self.render_diagram(theme, cx)),
                }
            }
        };
        root.children(self.menu.as_ref().map(|menu| menu.view.clone()))
    }
}

#[cfg(any(test, feature = "test-support"))]
impl ArchitectureView {
    pub fn has_started_loading(&self) -> bool {
        !matches!(self.state, State::Unstarted)
    }

    /// Whether the view still waits for the analysis or the layout.
    pub fn is_loading(&self) -> bool {
        match &self.state {
            State::Unstarted | State::Loading => true,
            State::Failed => false,
            State::Loaded(loaded) => {
                !loaded.analyzed.diagrams.is_empty()
                    && matches!(loaded.stage, Stage::Unarranged | Stage::Arranging { .. })
            }
        }
    }

    pub fn component_names(&self) -> Vec<String> {
        self.shown().map_or_else(Vec::new, |shown| {
            shown
                .graph
                .nodes
                .iter()
                .map(|node| node.name.clone())
                .collect()
        })
    }

    pub fn selected_name(&self) -> Option<String> {
        let shown = self.shown()?;
        Some(shown.graph.nodes[shown.selected?].name.clone())
    }

    /// `None` until a diagram has been drawn.
    pub fn zoom(&self) -> Option<f32> {
        self.shown()?.viewport.map(|viewport| viewport.zoom)
    }
}
