//! Tests of the view in a window.

use std::path::Path;
use std::sync::mpsc;

use architecture::{Dependency, Diagram, Evidence, Kind, Location, Rule};
use gpui::{
    Entity, Modifiers, ScrollDelta, TestAppContext, TouchPhase, VisualTestContext, point, size,
};
use ui::settings::Language;
use ui::test_support::{
    advance, assert_eventually, draw, install_defaults, project as tree, use_language,
};

use super::*;

const SHOP: &str = r#"
resource "aws_dynamodb_table" "orders" {}
resource "aws_sqs_queue" "jobs" {}
resource "aws_s3_bucket" "assets" {}
resource "aws_iam_role" "worker" {}
resource "aws_iam_role_policy" "worker" {
  role = aws_iam_role.worker.id
  policy = jsonencode({
    Statement = [{ Action = ["dynamodb:PutItem"], Resource = aws_dynamodb_table.orders.arn }]
  })
}
resource "aws_lambda_function" "worker" {
  role = aws_iam_role.worker.arn
  environment {
    variables = { QUEUE = aws_sqs_queue.jobs.url }
  }
}
"#;

const QUEUE: &str = r#"resource "aws_sqs_queue" "mail" {}"#;

pub(crate) fn depend(diagram: &mut Diagram, from: &str, to: &str, rules: &[Rule]) {
    let id = |id: &str| {
        let found = diagram
            .components
            .iter()
            .find(|component| component.id.as_str() == id);
        found.expect(id).id.clone()
    };
    let evidence = rules
        .iter()
        .map(|&rule| Evidence {
            location: Location {
                path: PathBuf::from("main.tf"),
                line: 1,
            },
            rule,
        })
        .collect();
    let dependency = Dependency {
        from: id(from),
        to: id(to),
        evidence,
    };
    diagram.dependencies.push(dependency);
}

fn open_with_dependencies<'a>(
    cx: &'a mut TestAppContext,
    folder: &Path,
    selection: Selection,
    dependencies: &'static [(&str, &str, Rule)],
) -> (Entity<ArchitectureView>, &'a mut VisualTestContext) {
    let folder = folder.to_path_buf();
    prepare(cx);
    let (view, cx) = cx.add_window_view(|_, cx| {
        let loader = Box::new(move |folder: &Path| {
            let mut analyzed = load::analyze_folder(folder);
            for &(from, to, rule) in dependencies {
                depend(&mut analyzed.diagrams[0], from, to, &[rule]);
            }
            analyzed
        });
        ArchitectureView::with_steps(folder, selection, loader, layout::arrange, cx)
    });
    wait(&view, cx);
    (view, cx)
}

fn open<'a>(
    cx: &'a mut TestAppContext,
    folder: &Path,
    selection: Selection,
) -> (Entity<ArchitectureView>, &'a mut VisualTestContext) {
    let folder = folder.to_path_buf();
    prepare(cx);
    let (view, cx) = cx.add_window_view(|_, cx| ArchitectureView::new(folder, selection, cx));
    wait(&view, cx);
    (view, cx)
}

fn prepare(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(install_defaults);
    cx.update(ui::context_menu::bind_keys);
    cx.update(bind_keys);
}

fn wait(view: &Entity<ArchitectureView>, cx: &mut VisualTestContext) {
    assert_eventually(cx, "the analysis and the layout end", |cx| {
        draw(cx);
        view.read_with(cx, |view, _| !view.is_loading())
    });
    draw(cx);
}

fn drawn(cx: &mut VisualTestContext, selector: String) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.into_boxed_str()))
}

fn component(cx: &mut VisualTestContext, id: &str, state: &str) -> Option<Bounds<Pixels>> {
    drawn(cx, format!("component:{id}:{state}"))
}

fn states(cx: &mut VisualTestContext) -> Vec<&'static str> {
    [
        "aws_dynamodb_table.orders",
        "aws_lambda_function.worker",
        "aws_s3_bucket.assets",
        "aws_sqs_queue.jobs",
    ]
    .into_iter()
    .map(|address| {
        ["selected", "plain", "dimmed"]
            .into_iter()
            .find(|state| component(cx, &format!(".:{address}"), state).is_some())
            .expect("drawn")
    })
    .collect()
}

fn click(cx: &mut VisualTestContext, position: gpui::Point<Pixels>) {
    cx.simulate_click(position, Modifiers::default());
    draw(cx);
}

fn click_on(cx: &mut VisualTestContext, selector: &str) {
    let bounds = drawn(cx, selector.to_string()).expect(selector);
    click(cx, bounds.center());
}

fn drag(cx: &mut VisualTestContext, from: gpui::Point<Pixels>, by: f32) {
    let to = from + point(px(by), px(0.0));
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    draw(cx);
}

fn names(view: &Entity<ArchitectureView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, _| view.component_names())
}

fn zoom(view: &Entity<ArchitectureView>, cx: &mut VisualTestContext) -> f32 {
    view.read_with(cx, |view, _| view.zoom()).expect("drawn")
}

// Summary: A view reads nothing until it is drawn.
#[gpui::test]
fn loading_starts_at_the_first_draw(cx: &mut TestAppContext) {
    struct Hidden {
        view: Entity<ArchitectureView>,
        visible: bool,
    }
    impl Render for Hidden {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .children(self.visible.then(|| self.view.clone()))
        }
    }

    // Arrange: A window that holds the view without showing it.
    let (_dir, root) = tree(&[("main.tf", SHOP)]);
    prepare(cx);
    let (hidden, cx) = cx.add_window_view(|_, cx| Hidden {
        view: cx.new(|cx| ArchitectureView::new(root.clone(), Selection::default(), cx)),
        visible: false,
    });
    let view = hidden.read_with(cx, |hidden, _| hidden.view.clone());

    // Act: Draw the window.
    draw(cx);

    // Assert: Nothing has started.
    assert!(!view.read_with(cx, |view, _| view.has_started_loading()));

    // Act: Show the view.
    hidden.update(cx, |hidden, cx| {
        hidden.visible = true;
        cx.notify();
    });
    wait(&view, cx);

    // Assert: The folder is analyzed.
    assert_eq!(names(&view, cx).len(), 4);
}

// Summary: The progress message appears after 200ms of loading and leaves with the result.
#[gpui::test]
fn the_progress_message_waits(cx: &mut TestAppContext) {
    // Arrange: A loader that waits to be released.
    let (_dir, root) = tree(&[("main.tf", SHOP)]);
    let (release, released) = mpsc::channel::<()>();
    prepare(cx);
    let (view, cx) = cx.add_window_view(|_, cx| {
        let loader = Box::new(move |folder: &Path| {
            released.recv().ok();
            load::analyze_folder(folder)
        });
        let selection = Selection::default();
        ArchitectureView::with_steps(root.clone(), selection, loader, layout::arrange, cx)
    });
    draw(cx);

    // Act: Let 199ms pass.
    advance(cx, Duration::from_millis(199));
    draw(cx);

    // Assert: There is no message.
    assert!(cx.debug_bounds("architecture-analyzing").is_none());

    // Act: Let 1ms more pass.
    advance(cx, Duration::from_millis(1));
    draw(cx);

    // Assert: The message is shown.
    assert!(cx.debug_bounds("architecture-analyzing").is_some());

    // Act: Release the loader.
    release.send(()).unwrap();
    wait(&view, cx);

    // Assert: The diagram replaces the message.
    assert!(cx.debug_bounds("architecture-analyzing").is_none());
    assert!(cx.debug_bounds("architecture-diagram").is_some());
}

// Summary: A folder without sources, without components, and a failure of the analysis or the
// layout each have their own message.
#[gpui::test]
fn each_empty_state_has_its_message(cx: &mut TestAppContext) {
    const MESSAGES: [&str; 3] = [
        "architecture-no-sources",
        "architecture-no-components",
        "architecture-failed",
    ];
    let load: fn(&Path) -> Analyzed = load::analyze_folder;
    let arrange: Arranger = layout::arrange;
    let cases = [
        (
            "no sources",
            "notes.txt",
            "hello",
            load,
            arrange,
            MESSAGES[0],
        ),
        (
            "no components",
            "main.tf",
            "locals {}",
            load,
            arrange,
            MESSAGES[1],
        ),
        (
            "only broken files",
            "main.tf",
            "resource {{{",
            load,
            arrange,
            MESSAGES[1],
        ),
        (
            "analysis panic",
            "main.tf",
            SHOP,
            |_| panic!("expected by the test"),
            arrange,
            MESSAGES[2],
        ),
        (
            "layout panic",
            "main.tf",
            SHOP,
            load,
            |_, _| panic!("expected by the test"),
            MESSAGES[2],
        ),
        (
            "layout error",
            "main.tf",
            SHOP,
            load,
            |_, _| Err("expected by the test".to_string()),
            MESSAGES[2],
        ),
    ];
    prepare(cx);
    for (name, file, text, load, arrange, expected) in cases {
        // Arrange: A folder with one file.
        let (_dir, root) = tree(&[(file, text)]);

        // Act: Open the view.
        let (view, cx) = cx.add_window_view(|_, cx| {
            ArchitectureView::with_steps(
                root.clone(),
                Selection::default(),
                Box::new(load),
                arrange,
                cx,
            )
        });
        wait(&view, cx);

        // Assert: Only the message of the case is shown.
        let shown: Vec<&str> = MESSAGES
            .into_iter()
            .filter(|message| cx.debug_bounds(message).is_some())
            .collect();
        assert_eq!(shown, [expected], "{name}");

        cx.update(|window, _| window.remove_window());
    }
}

// Summary: The number of files that could not be read is shown with their paths, and not when it
// is zero.
#[gpui::test]
fn unreadable_files_are_counted(cx: &mut TestAppContext) {
    // Arrange: One good file and two broken ones.
    let (_dir, root) = tree(&[
        ("main.tf", SHOP),
        ("a.tf", "resource {{{"),
        ("b.tf", "resource {{{"),
    ]);

    // Act: Open the view, and point at the count.
    let (_view, cx) = open(cx, &root, Selection::default());
    let count = cx.debug_bounds("architecture-unreadable:2");
    let center = count.expect("the count is two").center();
    cx.simulate_mouse_move(center, None, Modifiers::default());
    advance(cx, Duration::from_secs(1));
    draw(cx);

    // Assert: The tooltip lists the two paths.
    assert!(drawn(cx, "text-tooltip-a.tf\nb.tf".to_string()).is_some());

    // Act: Open a folder without a broken file.
    let (_dir, root) = tree(&[("main.tf", SHOP)]);
    let (_view, cx) = open(cx, &root, Selection::default());

    // Assert: There is no count.
    assert!(cx.debug_bounds("architecture-unreadable:0").is_none());
}

// Summary: The list of unreadable files ends with the number left out after ten paths.
#[test]
fn the_unreadable_list_stops_at_ten() {
    // Arrange: Twelve paths.
    let paths: Vec<PathBuf> = (0..12).map(|i| PathBuf::from(format!("{i}.tf"))).collect();

    // Act: Make the list.
    let list = unreadable_list(&paths, texts::texts_for(Language::En));

    // Assert: It has ten paths and the rest as a number.
    let expected = "0.tf\n1.tf\n2.tf\n3.tf\n4.tf\n5.tf\n6.tf\n7.tf\n8.tf\n9.tf\n2 more";
    assert_eq!(list, expected);
}

// Summary: A dependency with a name as its only evidence shows the legend.
#[gpui::test]
fn a_name_only_dependency_has_a_legend(cx: &mut TestAppContext) {
    // Arrange: Two queues with a dependency that a name alone is evidence of.
    let text = r#"resource "aws_sqs_queue" "jobs" {}
resource "aws_sqs_queue" "mail" {}"#;
    let (_dir, root) = tree(&[("main.tf", text)]);

    // Act: Open the view.
    let dependencies = &[(
        ".:aws_sqs_queue.jobs",
        ".:aws_sqs_queue.mail",
        Rule::ParameterName,
    )];
    let (_view, cx) = open_with_dependencies(cx, &root, Selection::default(), dependencies);

    // Assert: The legend is shown.
    assert!(cx.debug_bounds("architecture-legend").is_some());
}

// Summary: A chosen directory draws its selectable neighbors, no isolated heading, and only its own
// count in the picker.
#[gpui::test]
fn a_directory_draws_its_neighbors(cx: &mut TestAppContext) {
    // Arrange: The queue of `api` uses that of `batch`, which uses that of `web`.
    let (_dir, root) = tree(&[
        ("api/main.tf", QUEUE),
        ("batch/main.tf", QUEUE),
        ("web/main.tf", QUEUE),
    ]);
    let api = "component:api:aws_sqs_queue.mail";
    let batch = "component:batch:aws_sqs_queue.mail";
    let selection = Selection {
        scope: None,
        directory: Some(PathBuf::from("api")),
    };

    // Act: Open the view of `api`.
    let dependencies = &[
        (
            "api:aws_sqs_queue.mail",
            "batch:aws_sqs_queue.mail",
            Rule::Reference,
        ),
        (
            "batch:aws_sqs_queue.mail",
            "web:aws_sqs_queue.mail",
            Rule::Reference,
        ),
    ];
    let (view, cx) = open_with_dependencies(cx, &root, selection, dependencies);

    // Assert: The two queues are drawn without the heading for components without dependencies.
    assert_eq!(names(&view, cx).len(), 2);
    assert!(drawn(cx, format!("{api}:plain")).is_some());
    assert!(cx.debug_bounds("architecture-isolated-heading").is_none());

    // Act: Click the queue of `batch`.
    click_on(cx, &format!("{batch}:plain"));

    // Assert: It is selected.
    assert!(drawn(cx, format!("{batch}:selected")).is_some());

    // Act: Open the directory picker.
    click_on(cx, "architecture-directory");

    // Assert: The directory counts its own component.
    assert!(drawn(cx, "architecture-directories-item:api (1)".to_string()).is_some());
}

// Summary: The legend is shown for a diagram with a dependency on a policy alone, and not for one
// with a reference alone.
#[gpui::test]
fn the_legend_follows_the_dependencies(cx: &mut TestAppContext) {
    let reference_only = r#"resource "aws_sqs_queue" "jobs" {}
resource "aws_lambda_function" "worker" {
  environment {
    variables = { QUEUE = aws_sqs_queue.jobs.url }
  }
}"#;
    for (text, expected) in [(SHOP, true), (reference_only, false)] {
        // Arrange: A folder with the file of the case.
        let (_dir, root) = tree(&[("main.tf", text)]);

        // Act: Open the view.
        let (_view, cx) = open(cx, &root, Selection::default());

        // Assert: The legend is shown as the case says.
        assert_eq!(
            cx.debug_bounds("architecture-legend").is_some(),
            expected,
            "{expected}"
        );
        cx.update(|window, _| window.remove_window());
    }
}

// Summary: The legend is in the bar left of the unreadable count, and it alone shrinks when the
// bar is narrow.
#[gpui::test]
fn the_legend_gives_way_in_a_narrow_bar(cx: &mut TestAppContext) {
    // Arrange: A diagram with two pickers, an unreadable file and a legend.
    let mut files = environments().to_vec();
    files.push(("a.tf", "resource {{{"));
    let (_dir, root) = tree(&files);
    let (_view, cx) = open(cx, &root, Selection::default());
    let bounds = |cx: &mut VisualTestContext, selector: &str| {
        drawn(cx, selector.to_string()).expect(selector)
    };
    let unreadable = "architecture-unreadable:1";

    // Act: Read the places of the wide window.
    let legend = bounds(cx, "architecture-legend");
    let count = bounds(cx, unreadable);
    let pickers = bounds(cx, "architecture-directory");
    let area = bounds(cx, "architecture-diagram");

    // Assert: The legend is above the diagram and left of the count.
    assert!(legend.bottom() <= area.top(), "{legend:?} {area:?}");
    assert!(legend.right() <= count.left(), "{legend:?} {count:?}");
    let full = cx.update(|window, _| window.viewport_size().width);

    // Act: Narrow the window until half of the legend does not fit.
    let width = pickers.right() + (full - legend.left()) - legend.size.width / 2.0;
    cx.simulate_resize(size(width, px(600.0)));
    draw(cx);

    // Assert: Only the legend is narrower, and the buttons stay in the window.
    let narrow = bounds(cx, "architecture-legend");
    assert!(narrow.size.width < legend.size.width, "{narrow:?}");
    assert!(narrow.left() >= pickers.right(), "{narrow:?} {pickers:?}");
    assert!(
        narrow.right() <= bounds(cx, unreadable).left(),
        "{narrow:?}"
    );
    assert_eq!(bounds(cx, unreadable).size.width, count.size.width);
    assert_eq!(bounds(cx, "architecture-directory"), pickers);
    assert!(bounds(cx, "architecture-fit").right() <= width);

    // Act: Narrow the window until the count does not fit either.
    let width = pickers.right() + (full - count.right()) + px(8.0);
    cx.simulate_resize(size(width, px(600.0)));
    draw(cx);

    // Assert: The zoom buttons stay between the pickers and the edge of the window.
    assert!(bounds(cx, "architecture-zoom-out").left() >= pickers.right());
    assert!(bounds(cx, "architecture-fit").right() <= width);
}

// Summary: A picker opens under its button with the current item checked, and the arrow keys start
// from that item.
#[gpui::test]
fn a_picker_opens_below_its_button_at_the_current_item(cx: &mut TestAppContext) {
    // Arrange: Two directories of one environment and one of another.
    let (_dir, root) = tree(&environments());
    let (view, cx) = open(cx, &root, Selection::default());
    let all = cx.update(|_, cx| texts::texts(cx).all_directories);
    let directories = [
        all.to_string(),
        "api/prod (4)".to_string(),
        "batch/prod (1)".to_string(),
    ];
    let checked = |cx: &mut VisualTestContext, menu: &str, labels: &[String]| -> Vec<String> {
        labels
            .iter()
            .filter(|label| drawn(cx, format!("{menu}-item:{label}-check")).is_some())
            .cloned()
            .collect()
    };
    let assert_below = |cx: &mut VisualTestContext, button: &str, menu: &str| {
        let button = drawn(cx, button.to_string()).expect("button");
        let menu = drawn(cx, menu.to_string()).expect("menu");
        let gap = menu.origin - point(button.left(), button.bottom());
        assert!(f32::from(gap.x).abs() < 1.0, "{menu:?} {button:?}");
        assert!(f32::from(gap.y).abs() < 1.0, "{menu:?} {button:?}");
    };

    // Act: Open the directory picker.
    click_on(cx, "architecture-directory");

    // Assert: It is under the button, with all directories checked.
    assert_below(cx, "architecture-directory", "architecture-directories");
    let marked = checked(cx, "architecture-directories", &directories);
    assert_eq!(marked, [all]);

    // Act: Choose the batch directory and open the picker again.
    click_on(cx, "architecture-directories-item:batch/prod (1)");
    wait(&view, cx);
    click_on(cx, "architecture-directory");

    // Assert: The batch directory is checked.
    let marked = checked(cx, "architecture-directories", &directories);
    assert_eq!(marked, ["batch/prod (1)"]);

    // Act: Press Up and Enter.
    cx.simulate_keystrokes("up enter");
    wait(&view, cx);

    // Assert: The directory above the batch directory is chosen.
    let directory = view.read_with(cx, |view, _| view.selection()).directory;
    assert_eq!(directory, Some(PathBuf::from("api/prod")));

    // Act: Open the environment picker.
    click_on(cx, "architecture-environment");

    // Assert: It is under the button, with the shown environment checked.
    assert_below(cx, "architecture-environment", "architecture-environments");
    let environments = ["prod".to_string(), "stg".to_string()];
    let marked = checked(cx, "architecture-environments", &environments);
    assert_eq!(marked, ["prod"]);

    // Act: Choose the other environment and open the picker again.
    click_on(cx, "architecture-environments-item:stg");
    wait(&view, cx);
    click_on(cx, "architecture-environment");

    // Assert: The other environment is checked.
    let marked = checked(cx, "architecture-environments", &environments);
    assert_eq!(marked, ["stg"]);
}

// Summary: A click selects a component and dims what it does not touch, until the background is
// clicked or Escape is pressed.
#[gpui::test]
fn a_click_selects_a_component(cx: &mut TestAppContext) {
    // Arrange: A function that uses a table and a queue, and a bucket on its own.
    let (_dir, root) = tree(&[("main.tf", SHOP)]);
    let (view, cx) = open(cx, &root, Selection::default());

    // Act: Click the queue.
    click_on(cx, "component:.:aws_sqs_queue.jobs:plain");

    // Assert: The queue and its caller stay, and the others are dimmed.
    assert_eq!(states(cx), ["dimmed", "plain", "dimmed", "selected"]);
    let selected = view.read_with(cx, |view, _| view.selected_name());
    assert_eq!(selected.as_deref(), Some("jobs"));

    // Act: Press Escape.
    cx.simulate_keystrokes("escape");
    draw(cx);

    // Assert: Nothing is selected.
    assert_eq!(states(cx), ["plain", "plain", "plain", "plain"]);

    // Act: Click the function.
    click_on(cx, "component:.:aws_lambda_function.worker:plain");

    // Assert: The function is selected.
    assert_eq!(states(cx), ["plain", "selected", "dimmed", "plain"]);

    // Act: Click the background.
    let area = cx.debug_bounds("architecture-diagram").unwrap();
    click(cx, area.origin + point(px(3.0), px(3.0)));

    // Assert: Nothing is selected.
    assert_eq!(states(cx), ["plain", "plain", "plain", "plain"]);
}

// Summary: A press that moves 3px or more moves the diagram and keeps the selection, and one whose
// release was missed moves nothing.
#[gpui::test]
fn a_drag_does_not_select(cx: &mut TestAppContext) {
    // Arrange: A drawn diagram.
    let (_dir, root) = tree(&[("main.tf", SHOP)]);
    let (_view, cx) = open(cx, &root, Selection::default());
    let queue = "component:.:aws_sqs_queue.jobs:plain";
    let start = drawn(cx, queue.to_string()).unwrap();

    // Act: Drag the queue by 3px.
    drag(cx, start.center(), 3.0);

    // Assert: Nothing is selected, and the diagram moved with the pointer.
    assert_eq!(states(cx), ["plain", "plain", "plain", "plain"]);
    let after = drawn(cx, queue.to_string()).unwrap();
    assert_eq!(after.origin.x - start.origin.x, px(3.0));

    // Act: Press the queue and move by 2px.
    drag(cx, after.center(), 2.0);

    // Assert: It is a click.
    assert_eq!(states(cx), ["dimmed", "plain", "dimmed", "selected"]);

    // Act: Drag the background.
    let area = cx.debug_bounds("architecture-diagram").unwrap();
    drag(cx, area.origin + point(px(3.0), px(3.0)), 10.0);

    // Assert: The selection stays.
    assert_eq!(states(cx), ["dimmed", "plain", "dimmed", "selected"]);

    // Act: Press the function, move away and back, and release.
    let function = "component:.:aws_lambda_function.worker:plain";
    let start = drawn(cx, function.to_string()).unwrap().center();
    let away = start + point(px(10.0), px(0.0));
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(away, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(start, MouseButton::Left, Modifiers::default());
    draw(cx);

    // Assert: The selection stays.
    assert_eq!(states(cx), ["dimmed", "plain", "dimmed", "selected"]);

    // Act: Press the function, and release 10px away without a move.
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(away, MouseButton::Left, Modifiers::default());
    draw(cx);

    // Assert: The selection stays.
    assert_eq!(states(cx), ["dimmed", "plain", "dimmed", "selected"]);

    // Act: Press, and move with no button down, as after a release that was not received.
    let before = drawn(cx, function.to_string()).unwrap();
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(away, None, Modifiers::default());
    cx.simulate_mouse_move(away, MouseButton::Left, Modifiers::default());
    draw(cx);

    // Assert: The diagram does not move.
    assert_eq!(drawn(cx, function.to_string()), Some(before));
}

// Summary: A pinch and a scroll with Cmd keep the point under the pointer, within 0.1 to 2.0.
#[gpui::test]
fn zooming_keeps_the_point_under_the_pointer(cx: &mut TestAppContext) {
    // Arrange: A drawn diagram and the pointer on the center of the queue.
    let (_dir, root) = tree(&[("main.tf", SHOP)]);
    let (view, cx) = open(cx, &root, Selection::default());
    let queue = "component:.:aws_sqs_queue.jobs:plain";
    let before = drawn(cx, queue.to_string()).unwrap();
    let pointer = before.center();
    assert_eq!(zoom(&view, cx), 1.0);
    let assert_centered = |cx: &mut VisualTestContext, width: f32| {
        let after = drawn(cx, queue.to_string()).unwrap();
        let moved = after.center() - pointer;
        assert!(f32::from(moved.x).abs() < 1.0, "{after:?}");
        assert!(f32::from(moved.y).abs() < 1.0, "{after:?}");
        let ratio = f32::from(after.size.width) / f32::from(before.size.width);
        assert!((ratio - width).abs() < 0.02, "{ratio}");
    };

    // Act: Pinch out by a half.
    cx.simulate_event(PinchEvent {
        position: pointer,
        delta: 0.5,
        modifiers: Modifiers::default(),
        phase: TouchPhase::Moved,
    });
    draw(cx);

    // Assert: The zoom is 1.5 about the pointer.
    assert_eq!(zoom(&view, cx), 1.5);
    assert_centered(cx, 1.5);

    // Act: Scroll up with Cmd far beyond the limit.
    let scroll = |cx: &mut VisualTestContext, y: f32, modifiers: Modifiers| {
        cx.simulate_event(ScrollEvent {
            position: pointer,
            delta: ScrollDelta::Pixels(point(px(0.0), px(y))),
            modifiers,
            ..Default::default()
        });
        draw(cx);
    };
    scroll(cx, 2000.0, Modifiers::command());

    // Assert: The zoom stops at 2.0 about the pointer.
    assert_eq!(zoom(&view, cx), 2.0);
    assert_centered(cx, 2.0);

    // Act: Scroll down with Cmd far beyond the limit.
    scroll(cx, -20_000.0, Modifiers::command());

    // Assert: The zoom stops at 0.1.
    assert_eq!(zoom(&view, cx), 0.1);
}

// Summary: Choosing the environment that is shown keeps the directory, the selection and the view.
#[gpui::test]
fn choosing_the_shown_environment_changes_nothing(cx: &mut TestAppContext) {
    // Arrange: A zoomed diagram of one directory with a selected component.
    let (_dir, root) = tree(&environments());
    let (view, cx) = open(cx, &root, Selection::default());
    click_on(cx, "architecture-directory");
    click_on(cx, "architecture-directories-item:api/prod (4)");
    wait(&view, cx);
    let queue = "component:api/prod:aws_sqs_queue.jobs";
    click_on(cx, &format!("{queue}:plain"));
    click_on(cx, "architecture-zoom-in");
    let before = drawn(cx, format!("{queue}:selected")).expect("selected");
    let selection = view.read_with(cx, |view, _| view.selection());

    // Act: Choose the shown environment again.
    click_on(cx, "architecture-environment");
    click_on(cx, "architecture-environments-item:prod");
    wait(&view, cx);

    // Assert: The directory, the selection, the zoom and the position stay.
    assert_eq!(view.read_with(cx, |view, _| view.selection()), selection);
    assert_eq!(drawn(cx, format!("{queue}:selected")), Some(before));
}

// Summary: A press on the diagram keeps moving it outside its area, and a release there keeps the
// selection and ends the press.
#[gpui::test]
fn a_drag_goes_on_outside_the_diagram(cx: &mut TestAppContext) {
    // Arrange: A diagram with a selected component.
    let (_dir, root) = tree(&[("main.tf", SHOP)]);
    let (_view, cx) = open(cx, &root, Selection::default());
    click_on(cx, "component:.:aws_sqs_queue.jobs:plain");
    let queue = "component:.:aws_sqs_queue.jobs:selected";
    let start = drawn(cx, queue.to_string()).unwrap();
    let area = cx.debug_bounds("architecture-diagram").unwrap();
    let outside = point(start.center().x + px(50.0), area.top() - px(10.0));

    // Act: Press the background, and move to the bar above the diagram.
    let background = point(start.center().x, area.bottom() - px(3.0));
    cx.simulate_mouse_down(background, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(outside, MouseButton::Left, Modifiers::default());
    draw(cx);

    // Assert: The diagram moved with the pointer.
    let moved = drawn(cx, queue.to_string()).unwrap();
    assert_eq!(moved.origin.x - start.origin.x, px(50.0));

    // Act: Release there, and move back over the diagram with the button down.
    cx.simulate_mouse_up(outside, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(background, MouseButton::Left, Modifiers::default());
    draw(cx);

    // Assert: The diagram stays, and so does the selection.
    assert_eq!(drawn(cx, queue.to_string()), Some(moved));

    // Act: Press at the edge of the diagram, and release 2px outside it.
    let edge = point(area.center().x, area.top() + px(1.0));
    let above = point(edge.x, area.top() - px(1.0));
    cx.simulate_mouse_down(edge, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(above, MouseButton::Left, Modifiers::default());
    draw(cx);

    // Assert: The selection stays.
    assert_eq!(drawn(cx, queue.to_string()), Some(moved));
}

// Summary: A scroll without Cmd moves the diagram and keeps the whole of a small one in view.
#[gpui::test]
fn a_scroll_moves_the_diagram(cx: &mut TestAppContext) {
    // Arrange: A drawn diagram.
    let (_dir, root) = tree(&[("main.tf", SHOP)]);
    let (_view, cx) = open(cx, &root, Selection::default());
    let queue = "component:.:aws_sqs_queue.jobs:plain";
    let before = drawn(cx, queue.to_string()).unwrap();
    let scroll = |cx: &mut VisualTestContext, x: f32| {
        cx.simulate_event(ScrollEvent {
            position: before.center(),
            delta: ScrollDelta::Pixels(point(px(x), px(0.0))),
            ..Default::default()
        });
        draw(cx);
    };

    // Act: Scroll by 30.
    scroll(cx, -30.0);

    // Assert: The queue moved by 30.
    let after = drawn(cx, queue.to_string()).unwrap();
    assert_eq!(after.origin.x - before.origin.x, px(-30.0));

    // Act: Scroll far to the left.
    scroll(cx, -100_000.0);

    // Assert: The leftmost component is still inside the area.
    let area = cx.debug_bounds("architecture-diagram").unwrap();
    let function = component(cx, ".:aws_lambda_function.worker", "plain").expect("drawn");
    assert!(function.left() >= area.left(), "{function:?} {area:?}");
}

// Summary: A narrower window brings a diagram at its right edge back into view.
#[gpui::test]
fn a_resize_keeps_the_diagram_in_view(cx: &mut TestAppContext) {
    // Arrange: A diagram scrolled as far right as it goes.
    let (_dir, root) = tree(&[("main.tf", SHOP)]);
    let (_view, cx) = open(cx, &root, Selection::default());
    let area = cx.debug_bounds("architecture-diagram").unwrap();
    cx.simulate_event(ScrollEvent {
        position: area.center(),
        delta: ScrollDelta::Pixels(point(px(100_000.0), px(0.0))),
        ..Default::default()
    });
    draw(cx);

    // Act: Narrow the window.
    cx.simulate_resize(size(px(600.0), px(600.0)));
    draw(cx);

    // Assert: The function is drawn inside the window.
    let function = component(cx, ".:aws_lambda_function.worker", "plain").expect("drawn");
    assert!(function.left() < px(600.0), "{function:?}");
}

// Summary: The keys and the buttons zoom in steps about the center, show all without enlarging and
// go back to the first view.
#[gpui::test]
fn keys_and_buttons_zoom(cx: &mut TestAppContext) {
    // Arrange: A drawn diagram in a window that is narrower than the diagram.
    let (_dir, root) = tree(&[("main.tf", SHOP)]);
    let (view, cx) = open(cx, &root, Selection::default());
    view.update_in(cx, |view, window, cx| {
        window.focus(&view.focus_handle, cx);
    });
    draw(cx);
    let queue = "component:.:aws_sqs_queue.jobs:plain";
    let first = drawn(cx, queue.to_string()).unwrap();
    let center = cx.debug_bounds("architecture-diagram").unwrap().center();

    // Act: Press Cmd+=.
    cx.simulate_keystrokes("cmd-=");
    draw(cx);

    // Assert: The queue moved away from the center of the area by the step.
    let zoomed = drawn(cx, queue.to_string()).unwrap();
    let moved = (zoomed.center() - center) - (first.center() - center) * 1.2;
    assert!(f32::from(moved.x).abs() < 1.0, "{zoomed:?} {first:?}");
    assert!(f32::from(moved.y).abs() < 1.0, "{zoomed:?} {first:?}");

    // Act: Scroll, and press Cmd+0.
    cx.simulate_event(ScrollEvent {
        position: center,
        delta: ScrollDelta::Pixels(point(px(40.0), px(20.0))),
        ..Default::default()
    });
    cx.simulate_keystrokes("cmd-0");
    draw(cx);

    // Assert: The zoom and the position are the first ones.
    assert_eq!(drawn(cx, queue.to_string()), Some(first));

    // Act: Show all in the wide window.
    click_on(cx, "architecture-fit");

    // Assert: The small diagram is not enlarged.
    assert_eq!(zoom(&view, cx), 1.0);
    cx.simulate_resize(size(px(200.0), px(600.0)));
    draw(cx);

    // Act: Press Cmd+0.
    cx.simulate_keystrokes("cmd-0");
    draw(cx);

    // Assert: The first view is at 0.6.
    assert_eq!(zoom(&view, cx), 0.6);
    assert!(cx.debug_bounds("architecture-zoom:60").is_some());

    // Act: Show all.
    click_on(cx, "architecture-fit");

    // Assert: The zoom is below 0.6.
    let all = zoom(&view, cx);
    assert!(all < 0.6, "{all}");

    // Act: Press Cmd+0 and Cmd+=.
    cx.simulate_keystrokes("cmd-0 cmd-=");
    draw(cx);

    // Assert: The zoom is one step above 0.6.
    assert_eq!(zoom(&view, cx), 0.6 * 1.2);

    // Act: Click the button that zooms in.
    click_on(cx, "architecture-zoom-in");

    // Assert: The zoom is two steps above 0.6.
    assert_eq!(zoom(&view, cx), 0.6 * 1.2 * 1.2);

    // Act: Press Cmd+- and the button that zooms out.
    cx.simulate_keystrokes("cmd--");
    draw(cx);
    click_on(cx, "architecture-zoom-out");

    // Assert: The two steps are undone.
    assert!((zoom(&view, cx) - 0.6).abs() < 0.001);
}

// Summary: Components and the heading inside the area are drawn, also in part, components outside
// it are not, and small text is left out.
#[gpui::test]
fn only_what_can_be_seen_is_drawn(cx: &mut TestAppContext) {
    // Arrange: A drawn diagram in a narrow window, from the top left.
    let (_dir, root) = tree(&[("main.tf", SHOP)]);
    let (view, cx) = open(cx, &root, Selection::default());
    assert!(cx.debug_bounds("architecture-isolated-heading").is_some());
    cx.simulate_resize(size(px(150.0), px(600.0)));
    view_reset(&view, cx);

    // Assert: The function at the left is drawn, and the table at the right is not.
    assert!(component(cx, ".:aws_lambda_function.worker", "plain").is_some());
    assert!(component(cx, ".:aws_dynamodb_table.orders", "plain").is_none());
    assert!(
        cx.debug_bounds("component-name:.:aws_lambda_function.worker")
            .is_some()
    );

    // Act: Scroll until the function is partly left of the area.
    let area = cx.debug_bounds("architecture-diagram").unwrap();
    cx.simulate_event(ScrollEvent {
        position: area.center(),
        delta: ScrollDelta::Pixels(point(px(-30.0), px(0.0))),
        ..Default::default()
    });
    draw(cx);

    // Assert: It is drawn.
    let function = component(cx, ".:aws_lambda_function.worker", "plain").expect("drawn");
    assert!(function.left() < area.left(), "{function:?}");

    // Act: Zoom out to the smallest zoom.
    view.update(cx, |view, cx| {
        view.zoom_at_center(0.01, cx);
    });
    draw(cx);

    // Assert: The names are left out.
    assert!(
        cx.debug_bounds("component-name:.:aws_lambda_function.worker")
            .is_none()
    );
}

fn view_reset(view: &Entity<ArchitectureView>, cx: &mut VisualTestContext) {
    view.update_in(cx, |view, window, cx| {
        window.focus(&view.focus_handle, cx);
    });
    draw(cx);
    cx.simulate_keystrokes("cmd-0");
    draw(cx);
}

fn environment(name: &str) -> Option<Scope> {
    Some(Scope::Environment(Some(name.to_string())))
}

fn environments() -> [(&'static str, &'static str); 3] {
    [
        ("api/prod/main.tf", SHOP),
        ("batch/prod/main.tf", QUEUE),
        ("web/stg/main.tf", QUEUE),
    ]
}

// Summary: Choosing a directory and an environment shows their components, and another
// environment starts with every directory.
#[gpui::test]
fn the_pickers_switch_the_diagram(cx: &mut TestAppContext) {
    // Arrange: Two directories of one environment and one of another.
    let (_dir, root) = tree(&environments());
    let (view, cx) = open(cx, &root, Selection::default());
    assert_eq!(names(&view, cx).len(), 5);

    // Act: Choose the batch directory.
    click_on(cx, "architecture-directory");
    click_on(cx, "architecture-directories-item:batch/prod (1)");
    wait(&view, cx);

    // Assert: Only its queue is shown.
    assert_eq!(names(&view, cx), ["mail"]);
    assert_eq!(
        view.read_with(cx, |view, _| view.selection()),
        Selection {
            scope: environment("prod"),
            directory: Some(PathBuf::from("batch/prod")),
        }
    );

    // Act: Choose the other environment.
    click_on(cx, "architecture-environment");
    click_on(cx, "architecture-environments-item:stg");
    wait(&view, cx);

    // Assert: Its queue is shown.
    assert_eq!(names(&view, cx), ["mail"]);

    // Act: Choose the first environment again.
    click_on(cx, "architecture-environment");
    click_on(cx, "architecture-environments-item:prod");
    wait(&view, cx);

    // Assert: Every directory is shown.
    assert_eq!(names(&view, cx).len(), 5);
    assert_eq!(view.read_with(cx, |v, _| v.selection()).directory, None);
}

// Summary: Another directory or environment clears the selection and starts from the first zoom and
// position.
#[gpui::test]
fn switching_starts_over(cx: &mut TestAppContext) {
    let cases = [
        (
            "directory",
            "architecture-directory",
            "architecture-directories-item:All Directories",
            "architecture-directories-item:api/prod (4)",
        ),
        (
            "environment",
            "architecture-environment",
            "architecture-environments-item:stg",
            "architecture-environments-item:prod",
        ),
    ];
    let (_dir, root) = tree(&environments());
    prepare(cx);
    for (name, picker, away, back) in cases {
        // Arrange: The first view of one directory, then a zoomed one with a selection.
        let (view, cx) = open(cx, &root, Selection::default());
        let choose = |cx: &mut VisualTestContext, item: &str| {
            click_on(cx, picker);
            click_on(cx, item);
            wait(&view, cx);
        };
        click_on(cx, "architecture-directory");
        click_on(cx, "architecture-directories-item:api/prod (4)");
        wait(&view, cx);
        choose(cx, away);
        choose(cx, back);
        let queue = "component:api/prod:aws_sqs_queue.jobs:plain";
        let shown = view.read_with(cx, |view, _| view.component_names());
        let first = drawn(cx, queue.to_string());
        if let Some(first) = first {
            click(cx, first.center());
        }
        click_on(cx, "architecture-zoom-in");

        // Act: Choose another one, and come back.
        choose(cx, away);
        choose(cx, back);

        // Assert: Nothing is selected, and the zoom and the position are the first ones.
        let selected = view.read_with(cx, |view, _| view.selected_name());
        assert_eq!(selected, None, "{name}");
        assert_eq!(zoom(&view, cx), 1.0, "{name}");
        assert_eq!(names(&view, cx), shown, "{name}");
        assert_eq!(drawn(cx, queue.to_string()), first, "{name}");
        cx.update(|window, _| window.remove_window());
    }
}

// Summary: The environment that no path names and the folder itself have labels of their own.
#[gpui::test]
fn unnamed_things_have_labels(cx: &mut TestAppContext) {
    let cases = [
        (
            "no environment",
            [("app/prod/main.tf", QUEUE), ("shared/main.tf", SHOP)],
            "architecture-environment-label:No environment",
        ),
        (
            "the folder itself",
            [("main.tf", SHOP), ("sub/main.tf", QUEUE)],
            "architecture-directories-item:. (4)",
        ),
    ];
    prepare(cx);
    for (name, files, expected) in cases {
        // Arrange: The folder of the case.
        let (_dir, root) = tree(&files);
        let (_view, cx) = open(cx, &root, Selection::default());

        // Act: Open the directory picker when there is one.
        if drawn(cx, "architecture-directory".to_string()).is_some() {
            click_on(cx, "architecture-directory");
        }

        // Assert: The label of the case is drawn.
        assert!(drawn(cx, expected.to_string()).is_some(), "{name}");
        cx.update(|window, _| window.remove_window());
    }
}

// Summary: A saved selection comes back, except that a gone directory gives every directory and a
// gone environment gives the first diagram with every directory.
#[gpui::test]
fn a_saved_selection_is_restored(cx: &mut TestAppContext) {
    let selection = |name: &str, directory: Option<&str>| Selection {
        scope: environment(name),
        directory: directory.map(PathBuf::from),
    };
    let cases = [
        (
            "both are there",
            selection("prod", Some("batch/prod")),
            selection("prod", Some("batch/prod")),
        ),
        (
            "the other environment",
            selection("stg", None),
            selection("stg", None),
        ),
        (
            "the directory is gone",
            selection("stg", Some("gone")),
            selection("stg", None),
        ),
        (
            "the environment is gone",
            selection("qa", Some("batch/prod")),
            selection("prod", None),
        ),
    ];
    let (_dir, root) = tree(&environments());
    for (name, saved, expected) in cases {
        // Act: Open the view with the saved selection.
        let (view, cx) = open(cx, &root, saved);

        // Assert: The selection is that of the case.
        assert_eq!(
            view.read_with(cx, |view, _| view.selection()),
            expected,
            "{name}"
        );
        cx.update(|window, _| window.remove_window());
    }
}

// Summary: A saved selection of the diagram that names no environment is restored.
#[gpui::test]
fn the_unnamed_environment_is_restored(cx: &mut TestAppContext) {
    // Arrange: A named environment with more components than the unnamed one.
    let (_dir, root) = tree(&[("app/prod/main.tf", SHOP), ("shared/main.tf", QUEUE)]);
    let saved = Selection {
        scope: Some(Scope::Environment(None)),
        directory: None,
    };

    // Act: Open the view with the unnamed environment.
    let (view, cx) = open(cx, &root, saved.clone());

    // Assert: Its queue is shown.
    assert_eq!(names(&view, cx), ["mail"]);
    assert_eq!(view.read_with(cx, |view, _| view.selection()), saved);
}

// Summary: A component whose name is cut short shows the whole of it in a tooltip, and a short
// one has no tooltip.
#[gpui::test]
fn a_long_name_has_a_tooltip(cx: &mut TestAppContext) {
    // Arrange: A queue with a name of 80 characters and one with a short name.
    let long = "q".repeat(80);
    let text = format!(
        "resource \"aws_sqs_queue\" \"{long}\" {{}}\nresource \"aws_sqs_queue\" \"mail\" {{}}"
    );
    let (_dir, root) = tree(&[("main.tf", &text)]);
    let (_view, cx) = open(cx, &root, Selection::default());
    let hover = |cx: &mut VisualTestContext, name: &str| {
        let bounds = component(cx, &format!(".:aws_sqs_queue.{name}"), "plain").expect("drawn");
        cx.simulate_mouse_move(bounds.center(), None, Modifiers::default());
        advance(cx, Duration::from_secs(1));
        draw(cx);
        drawn(cx, format!("text-tooltip-{name}\nAmazon SQS")).is_some()
    };

    // Act & Assert: Only the long name shows a tooltip.
    assert!(!hover(cx, "mail"));
    assert!(hover(cx, &long));
}

// Summary: A component is from 120px to 260px wide.
#[gpui::test]
fn component_widths_have_limits(cx: &mut TestAppContext) {
    prepare(cx);
    for (name, expected) in [("q".to_string(), 120.0), ("q".repeat(80), 260.0)] {
        // Arrange: A folder with one queue of the name.
        let text = format!("resource \"aws_sqs_queue\" \"{name}\" {{}}");
        let (_dir, root) = tree(&[("main.tf", &text)]);

        // Act: Open the view.
        let (_view, cx) = open(cx, &root, Selection::default());

        // Assert: The queue is as wide as the limit.
        let id = format!(".:aws_sqs_queue.{name}");
        let bounds = component(cx, &id, "plain").expect("drawn");
        assert_eq!(bounds.size.width, px(expected), "{name}");
        cx.update(|window, _| window.remove_window());
    }
}

// Summary: A folder without a diagram keeps the saved selection.
#[gpui::test]
fn a_folder_without_a_diagram_keeps_the_saved_selection(cx: &mut TestAppContext) {
    // Arrange: A folder whose only source is not UTF-8, and a saved selection.
    let (_dir, root) = tree::<&str>(&[]);
    std::fs::write(root.join("latin.tf"), b"# caf\xe9\n").unwrap();
    let saved = Selection {
        scope: environment("prod"),
        directory: Some(PathBuf::from("api")),
    };

    // Act: Open the view.
    let (view, cx) = open(cx, &root, saved.clone());

    // Assert: The selection is the saved one.
    assert!(cx.debug_bounds("architecture-no-components").is_some());
    assert_eq!(view.read_with(cx, |view, _| view.selection()), saved);
}

fn code_and_environments() -> Vec<(&'static str, &'static str)> {
    vec![
        ("api/go.mod", "module example.com/api\n"),
        (
            "api/main.go",
            r#"package main

import (
	"net/http"

	"github.com/aws/aws-sdk-go-v2/service/s3"
)

func main() {
	_ = s3.Options{}
	http.ListenAndServe(":80", nil)
}
"#,
        ),
        ("batch/go.mod", "module example.com/batch\n"),
        (
            "batch/main.go",
            r#"package main

import (
	"github.com/aws/aws-lambda-go/lambda"
	"github.com/jackc/pgx/v5"
)

func main() {
	pgx.Connect(nil, "")
	lambda.Start(nil)
}
"#,
        ),
        ("batch/tool/main.go", "package main\n\nfunc main() {}\n"),
        ("infra/prod/main.tf", SHOP),
        (
            "infra/prod/queues.tf",
            r#"resource "aws_sqs_queue" "a" {}
resource "aws_sqs_queue" "b" {}"#,
        ),
        ("shared/main.tf", QUEUE),
    ]
}

fn details(
    view: &Entity<ArchitectureView>,
    cx: &mut VisualTestContext,
) -> Vec<(String, String, bool)> {
    view.read_with(cx, |view, _| {
        let shown = view.shown().expect("shown");
        shown
            .graph
            .nodes
            .iter()
            .map(|node| {
                (
                    node.id.as_str().to_string(),
                    node.detail.clone(),
                    node.outside,
                )
            })
            .collect()
    })
}

fn lines(expected: &[(&str, &str, bool)]) -> Vec<(String, String, bool)> {
    expected
        .iter()
        .map(|&(id, detail, outside)| (id.to_string(), detail.to_string(), outside))
        .collect()
}

// Summary: The code is shown first, and the code and each environment come back when the view is
// opened with its selection.
#[gpui::test]
fn the_scope_is_chosen_and_restored(cx: &mut TestAppContext) {
    // Arrange: The first view of code beside environments.
    let (_dir, root) = tree(&code_and_environments());
    let (view, cx) = open(cx, &root, Selection::default());
    let programs_and_uses = ["api", "tool", "batch", "PostgreSQL", "S3"];

    // Assert: The code is shown.
    assert_eq!(names(&view, cx), programs_and_uses);
    assert!(drawn(cx, "architecture-environment-label:Code".to_string()).is_some());
    let code = view.read_with(cx, |view, _| view.selection());
    assert_eq!(code.scope, Some(Scope::Code));

    // Act: Choose `prod`.
    click_on(cx, "architecture-environment");
    click_on(cx, "architecture-environments-item:prod");
    wait(&view, cx);

    // Assert: Its components are shown.
    assert_eq!(names(&view, cx).len(), 6);
    let prod = view.read_with(cx, |view, _| view.selection());
    assert_eq!(prod.scope, environment("prod"));

    // Act: Choose the code again.
    click_on(cx, "architecture-environment");
    click_on(cx, "architecture-environments-item:Code");
    wait(&view, cx);

    // Assert: The code is shown.
    assert_eq!(names(&view, cx), programs_and_uses);
    assert_eq!(view.read_with(cx, |view, _| view.selection()), code);
    cx.update(|window, _| window.remove_window());

    let unnamed = Selection {
        scope: Some(Scope::Environment(None)),
        directory: None,
    };
    for (saved, count) in [(prod, 6), (unnamed, 1), (code, 5)] {
        // Act: Open the view with the saved selection.
        let (view, cx) = open(cx, &root, saved.clone());

        // Assert: The diagram of the selection is shown.
        assert_eq!(names(&view, cx).len(), count, "{saved:?}");
        assert_eq!(view.read_with(cx, |view, _| view.selection()), saved);
        cx.update(|window, _| window.remove_window());
    }
}

// Summary: The directory list has only the directories of programs, and a chosen directory shows
// what its programs use, as outside and without a directory.
#[gpui::test]
fn used_components_have_no_directory(cx: &mut TestAppContext) {
    // Arrange: The code of two modules.
    let (_dir, root) = tree(&code_and_environments());
    let (view, cx) = open(cx, &root, Selection::default());

    // Act: Open the directory picker.
    click_on(cx, "architecture-directory");

    // Assert: The list is the entry for all directories and the two modules, and nothing else.
    let mut bounds_of = |selector: &str| drawn(cx, selector.to_string()).expect(selector);
    let menu = bounds_of("architecture-directories");
    let [all, api, batch] = ["All Directories", "api (1)", "batch (2)"]
        .map(|label| bounds_of(&format!("architecture-directories-item:{label}")));
    assert_eq!(api.top(), all.bottom());
    assert_eq!(batch.top(), api.bottom());
    assert_eq!(menu.bottom() - batch.bottom(), all.top() - menu.top());

    // Act: Choose `api`.
    click_on(cx, "architecture-directories-item:api (1)");
    wait(&view, cx);

    // Assert: The program and what it uses are shown, the latter as outside.
    assert_eq!(
        details(&view, cx),
        lines(&[
            ("api:main", "Go · Server", false),
            ("uses:s3", "Storage", true),
        ])
    );
}

// Summary: The second lines of programs and of what they use follow the language.
#[gpui::test]
fn second_lines_follow_the_language(cx: &mut TestAppContext) {
    // Arrange: The code in English.
    let (_dir, root) = tree(&code_and_environments());
    let (view, cx) = open(cx, &root, Selection::default());

    // Assert: The lines are in English.
    assert_eq!(
        details(&view, cx),
        lines(&[
            ("api:main", "Go · Server", false),
            ("batch/tool:main", "Go · Program", false),
            ("batch:main", "Go · Lambda function", false),
            ("uses:postgresql", "Database", false),
            ("uses:s3", "Storage", false),
        ])
    );

    // Act: Switch to Japanese.
    cx.update(|_, cx| use_language(cx, Language::Ja));
    wait(&view, cx);

    // Assert: The lines and the label of the code are in Japanese.
    assert_eq!(
        details(&view, cx),
        lines(&[
            ("api:main", "Go · サーバー", false),
            ("batch/tool:main", "Go · プログラム", false),
            ("batch:main", "Go · 関数（Lambda）", false),
            ("uses:postgresql", "データベース", false),
            ("uses:s3", "ストレージ", false),
        ])
    );
    assert!(drawn(cx, "architecture-environment-label:コード".to_string()).is_some());

    // Act: Open the environment picker.
    click_on(cx, "architecture-environment");

    // Assert: Its entry for the code is in Japanese.
    assert!(drawn(cx, "architecture-environments-item:コード".to_string()).is_some());
}

// Summary: What programs use is outside also for the directory at the repository root.
#[gpui::test]
fn used_components_are_outside_the_root_directory(cx: &mut TestAppContext) {
    // Arrange: A module at the root beside another module.
    let (_dir, root) = tree(&[
        ("go.mod", "module example.com/api\n"),
        (
            "main.go",
            "package main\n\nimport \"github.com/aws/aws-sdk-go-v2/service/s3\"\n\nfunc main() { _ = s3.Options{} }\n",
        ),
        ("batch/go.mod", "module example.com/batch\n"),
        (
            "batch/main.go",
            "package main\n\nimport \"github.com/jackc/pgx/v5\"\n\nfunc main() { pgx.Connect(nil, \"\") }\n",
        ),
    ]);
    let (view, cx) = open(cx, &root, Selection::default());

    // Act: Choose the root directory.
    click_on(cx, "architecture-directory");
    click_on(cx, "architecture-directories-item:. (1)");
    wait(&view, cx);

    // Assert: The program and what it uses are shown, the latter as outside.
    assert_eq!(
        details(&view, cx),
        lines(&[
            (".:main", "Go · Program", false),
            ("uses:s3", "Storage", true),
        ])
    );
}

// Summary: Each kind of used component has its label in each language.
#[test]
fn each_kind_has_its_label() {
    // Arrange: The labels of every kind.
    let cases = [
        (Kind::Function, "Function", "関数"),
        (Kind::Container, "Container", "コンテナ"),
        (Kind::Server, "Server", "サーバー"),
        (Kind::Database, "Database", "データベース"),
        (Kind::Cache, "Cache", "キャッシュ"),
        (Kind::Search, "Search", "検索"),
        (Kind::Storage, "Storage", "ストレージ"),
        (Kind::Queue, "Queue", "キュー"),
        (Kind::Topic, "Topic", "トピック"),
        (Kind::Stream, "Stream", "ストリーム"),
        (Kind::Broker, "Message broker", "メッセージブローカー"),
        (Kind::Event, "Events", "イベント"),
        (Kind::Workflow, "Workflow", "ワークフロー"),
        (Kind::Api, "API", "API"),
        (Kind::LoadBalancer, "Load balancer", "ロードバランサー"),
        (Kind::Cdn, "CDN", "CDN"),
        (Kind::Auth, "Authentication", "認証"),
        (Kind::Email, "Email", "メール"),
        (Kind::DataProcessing, "Data processing", "データ処理"),
        (Kind::Ai, "AI", "AI"),
        (Kind::CloudService, "Cloud service", "クラウドのサービス"),
        (Kind::ExternalService, "External service", "外部サービス"),
        (Kind::Program, "Program", "プログラム"),
    ];
    for (kind, english, japanese) in cases {
        // Act: Look the kind up in both languages.
        let found = [Language::En, Language::Ja]
            .map(|language| (crate::texts::texts_for(language).used_detail)(kind));

        // Assert: They are the labels of the case.
        assert_eq!(found, [english, japanese]);
    }
}
