//! Tells screen readers what the parts of a window are.

use std::{
    collections::HashSet,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

use accesskit::{
    Action, ActionData, ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, Live, Node, NodeId, Role,
    TextPosition, TextSelection, Toggled, TreeId, TreeInfo, TreeUpdate,
};
use accesskit_unix::Adapter;

use crate::Rect;

const ROOT: NodeId = NodeId(0);
/// A text is handed over in pieces, whose letters the protocol counts with one byte.
const MAX_RUN_LETTERS: usize = 200;
const TOOLKIT: &str = "rtk";

/// The place of a caret as a line and a number of letters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caret {
    pub line: usize,
    pub letter: usize,
}

impl Caret {
    /// Returns the caret at a byte of the text of one line.
    pub fn in_line(line: usize, text: &str, byte: usize) -> Self {
        let letter = text.char_indices().take_while(|(start, _)| *start < byte).count();
        Self { line, letter }
    }
}

/// A text that can be read letter by letter.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReadableText {
    pub lines: Vec<String>,
    pub caret: Caret,
    /// The other end of the selection, which is at the caret when nothing is selected.
    pub anchor: Caret,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PartKind {
    /// A question that everything after it belongs to.
    Dialog,
    /// A menu that everything after it belongs to.
    Menu,
    Heading,
    Text,
    /// Something that is read as soon as it appears.
    Message,
    Button,
    /// A button that stays pressed.
    Toggle(bool),
    Switch(bool),
    /// One of several choices.
    Choice(bool),
    MenuItem,
    ListItem(bool),
    Tab(bool),
    /// A value from 0 to 1.
    Slider(f32),
    Field(ReadableText),
    /// A field whose text must not be read aloud.
    SecretField(ReadableText),
    Document(ReadableText),
    Terminal(ReadableText),
}

/// A part of a window that a screen reader can name.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub id: u64,
    pub kind: PartKind,
    pub name: String,
    pub detail: String,
    pub place: Rect,
}

/// What the user asks for through a screen reader.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ReaderRequest {
    Use(u64),
    Focus(u64),
    /// A value from 0 to 1 for a slider.
    SetValue(u64, f32),
}

type Requests = Arc<Mutex<Vec<ReaderRequest>>>;
type Wake = Arc<dyn Fn() + Send + Sync>;

/// Wakes the program when a screen reader starts.
struct Start {
    is_active: Arc<AtomicBool>,
    wake: Wake,
}

impl ActivationHandler for Start {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        self.is_active.store(true, Ordering::Release);
        (self.wake)();
        None
    }
}

struct Stop(Arc<AtomicBool>);

impl DeactivationHandler for Stop {
    fn deactivate_accessibility(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct Answers {
    requests: Requests,
    wake: Wake,
}

impl ActionHandler for Answers {
    fn do_action(&mut self, request: ActionRequest) {
        let id = request.target_node.0;
        let request = match (request.action, request.data) {
            (Action::Click, _) => ReaderRequest::Use(id),
            (Action::Focus, _) => ReaderRequest::Focus(id),
            (Action::SetValue, Some(ActionData::NumericValue(value))) => ReaderRequest::SetValue(id, value as f32),
            _ => return,
        };
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request);
        (self.wake)();
    }
}

/// What the screen reader knows now.
#[derive(Clone, Debug, Default, PartialEq)]
struct Known {
    title: String,
    parts: Vec<Part>,
    focus: Option<u64>,
}

/// The connection of one window to screen readers.
pub struct Reader {
    adapter: Adapter,
    is_active: Arc<AtomicBool>,
    requests: Requests,
    known: Option<Known>,
}

impl Reader {
    /// Waits for a screen reader, which costs nothing until one starts.
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let wake: Wake = Arc::new(wake);
        let is_active = Arc::new(AtomicBool::new(false));
        let requests = Requests::default();
        let start = Start {
            is_active: is_active.clone(),
            wake: wake.clone(),
        };
        let answers = Answers {
            requests: requests.clone(),
            wake,
        };
        Self {
            adapter: Adapter::new(start, answers, Stop(is_active.clone())),
            is_active,
            requests,
            known: None,
        }
    }

    /// Returns whether anybody listens, without which nothing needs to be described.
    pub fn is_active(&self) -> bool {
        self.is_active.load(Ordering::Acquire)
    }

    pub fn set_window_focus(&mut self, has_focus: bool) {
        self.adapter.update_window_focus_state(has_focus);
    }

    pub fn take_requests(&mut self) -> Vec<ReaderRequest> {
        std::mem::take(&mut self.requests.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Describes the window as it looks now.
    pub fn tell(&mut self, title: &str, parts: Vec<Part>, focus: Option<u64>) {
        if !self.is_active() {
            self.known = None;
            return;
        }
        let now = Known {
            title: title.to_owned(),
            parts,
            focus,
        };
        if self.known.as_ref() != Some(&now) {
            self.adapter.update_if_active(|| tree(&now));
            self.known = Some(now);
        }
    }
}

/// Returns a number for a piece of a text, which stays the same while the text changes elsewhere.
fn run_id(owner: u64, line: usize, piece: usize) -> NodeId {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    (owner, line, piece).hash(&mut hasher);
    NodeId(hasher.finish())
}

/// Returns the places where words begin, which screen readers use to go from word to word.
fn word_starts(letters: &[char]) -> Vec<u8> {
    let is_start = |place: &usize| {
        let before = place.checked_sub(1).map(|before| letters[before]);
        !letters[*place].is_whitespace() && before.is_none_or(char::is_whitespace)
    };
    (0..letters.len()).filter(is_start).map(|place| place as u8).collect()
}

/// Adds the pieces of a text below its part.
fn add_text(owner: u64, part: &mut Node, text: &ReadableText, nodes: &mut Vec<(NodeId, Node)>) {
    let empty = [String::new()];
    let lines = if text.lines.is_empty() { &empty[..] } else { &text.lines };
    let mut runs = Vec::new();
    for (number, line) in lines.iter().enumerate() {
        let is_last = number + 1 == lines.len();
        let mut letters: Vec<char> = line.chars().collect();
        if !is_last {
            letters.push('\n');
        }
        let count = letters.len().div_ceil(MAX_RUN_LETTERS).max(1);
        for piece in 0..count {
            let end = letters.len().min((piece + 1) * MAX_RUN_LETTERS);
            let part = &letters[piece * MAX_RUN_LETTERS..end];
            let mut run = Node::new(Role::TextRun);
            run.set_value(part.iter().collect::<String>());
            run.set_character_lengths(part.iter().map(|letter| letter.len_utf8() as u8).collect::<Vec<_>>());
            run.set_word_starts(word_starts(part));
            if piece > 0 {
                run.set_previous_on_line(run_id(owner, number, piece - 1));
            }
            if piece + 1 < count {
                run.set_next_on_line(run_id(owner, number, piece + 1));
            }
            runs.push(run_id(owner, number, piece));
            nodes.push((run_id(owner, number, piece), run));
        }
    }
    let position = |caret: Caret| {
        let line = caret.line.min(lines.len() - 1);
        let letter = caret.letter.min(lines[line].chars().count());
        // A caret at the end of a full piece belongs to that piece, since there may be no next one.
        let piece = letter.saturating_sub(1) / MAX_RUN_LETTERS;
        TextPosition {
            node: run_id(owner, line, piece),
            character_index: letter - piece * MAX_RUN_LETTERS,
        }
    };
    part.set_children(runs);
    part.set_text_selection(TextSelection {
        anchor: position(text.anchor),
        focus: position(text.caret),
    });
}

fn role(kind: &PartKind) -> Role {
    match kind {
        PartKind::Dialog => Role::Dialog,
        PartKind::Menu => Role::Menu,
        PartKind::Heading => Role::Heading,
        PartKind::Text => Role::Label,
        PartKind::Message => Role::Status,
        PartKind::Button | PartKind::Toggle(_) => Role::Button,
        PartKind::Switch(_) => Role::Switch,
        PartKind::Choice(_) => Role::RadioButton,
        PartKind::MenuItem => Role::MenuItem,
        PartKind::ListItem(_) => Role::ListItem,
        PartKind::Tab(_) => Role::Tab,
        PartKind::Slider(_) => Role::Slider,
        PartKind::Field(_) => Role::TextInput,
        PartKind::SecretField(_) => Role::PasswordInput,
        PartKind::Document(_) => Role::MultilineTextInput,
        PartKind::Terminal(_) => Role::Terminal,
    }
}

fn describe(part: &Part, nodes: &mut Vec<(NodeId, Node)>) -> Node {
    let mut node = Node::new(role(&part.kind));
    if matches!(part.kind, PartKind::Text | PartKind::Message | PartKind::Heading) {
        // The name of a plain text is what it says.
        node.set_value(part.name.as_str());
    }
    node.set_label(part.name.as_str());
    if !part.detail.is_empty() {
        node.set_description(part.detail.as_str());
    }
    let Rect { x, y, width, height } = part.place;
    let (left, top) = (f64::from(x), f64::from(y));
    node.set_bounds(accesskit::Rect {
        x0: left,
        y0: top,
        x1: left + f64::from(width),
        y1: top + f64::from(height),
    });
    let is_plain = matches!(
        part.kind,
        PartKind::Dialog | PartKind::Menu | PartKind::Heading | PartKind::Text | PartKind::Message
    );
    if !is_plain {
        node.add_action(Action::Focus);
    }
    match &part.kind {
        PartKind::Toggle(is_on) | PartKind::Switch(is_on) | PartKind::Choice(is_on) => {
            node.set_toggled(Toggled::from(*is_on));
            node.add_action(Action::Click);
        }
        PartKind::ListItem(is_selected) | PartKind::Tab(is_selected) => {
            node.set_selected(*is_selected);
            node.add_action(Action::Click);
        }
        PartKind::Button | PartKind::MenuItem => node.add_action(Action::Click),
        PartKind::Slider(value) => {
            node.set_numeric_value(f64::from(*value));
            node.set_min_numeric_value(0.0);
            node.set_max_numeric_value(1.0);
            node.add_action(Action::SetValue);
        }
        PartKind::Field(text) | PartKind::SecretField(text) | PartKind::Document(text) | PartKind::Terminal(text) => {
            add_text(part.id, &mut node, text, nodes)
        }
        PartKind::Message => node.set_live(Live::Polite),
        PartKind::Dialog => node.set_modal(),
        PartKind::Menu | PartKind::Heading | PartKind::Text => {}
    }
    node
}

/// Returns everything a screen reader needs to know of a window.
fn tree(known: &Known) -> TreeUpdate {
    let mut nodes = Vec::new();
    let mut seen = HashSet::from([ROOT.0]);
    let mut root = Node::new(Role::Window);
    root.set_label(known.title.as_str());
    // The dialog or menu that lies over everything before it.
    let mut dialog: Option<(NodeId, Node)> = None;
    for part in &known.parts {
        // Two parts with one number would confuse the protocol, so the first one stands for both.
        if !seen.insert(part.id) {
            continue;
        }
        let id = NodeId(part.id);
        let node = describe(part, &mut nodes);
        if matches!(part.kind, PartKind::Dialog | PartKind::Menu) {
            root.push_child(id);
            nodes.extend(dialog.replace((id, node)));
            continue;
        }
        dialog.as_mut().map_or(&mut root, |(_, dialog)| dialog).push_child(id);
        nodes.push((id, node));
    }
    let last_dialog = dialog.as_ref().map(|(id, _)| *id);
    nodes.extend(dialog);
    nodes.push((ROOT, root));
    let focus = known.focus.filter(|focus| seen.contains(focus)).map(NodeId);
    let mut info = TreeInfo::new(ROOT);
    info.toolkit_name = Some(TOOLKIT.to_owned());
    TreeUpdate {
        nodes,
        tree: Some(info),
        tree_id: TreeId::ROOT,
        focus: focus.or(last_dialog).unwrap_or(ROOT),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(id: u64, kind: PartKind) -> Part {
        Part {
            id,
            kind,
            name: format!("part {id}"),
            detail: String::new(),
            place: Rect::new(0.0, 0.0, 10.0, 10.0),
        }
    }

    fn tree_of(parts: Vec<Part>, focus: Option<u64>) -> TreeUpdate {
        tree(&Known {
            title: "Window".to_owned(),
            parts,
            focus,
        })
    }

    fn node(update: &TreeUpdate, id: NodeId) -> &Node {
        let found = update.nodes.iter().find(|(other, _)| *other == id);
        &found.expect("the part is in the tree").1
    }

    #[test]
    fn a_question_holds_its_buttons_and_gets_the_focus() {
        let parts = vec![
            part(1, PartKind::Button),
            part(2, PartKind::Dialog),
            part(3, PartKind::Button),
        ];
        let update = tree_of(parts, None);
        assert_eq!(update.focus, NodeId(2));
        assert_eq!(node(&update, ROOT).children(), [NodeId(1), NodeId(2)]);
        assert_eq!(node(&update, NodeId(2)).children(), [NodeId(3)]);
    }

    #[test]
    fn a_focus_on_something_unknown_goes_to_the_window() {
        assert_eq!(tree_of(vec![part(1, PartKind::Button)], Some(9)).focus, ROOT);
        assert_eq!(tree_of(vec![part(1, PartKind::Button)], Some(1)).focus, NodeId(1));
    }

    #[test]
    fn numbers_that_appear_twice_are_told_once() {
        let update = tree_of(vec![part(1, PartKind::Button), part(1, PartKind::Text)], None);
        assert_eq!(node(&update, ROOT).children(), [NodeId(1)]);
    }

    #[test]
    fn long_lines_are_cut_and_the_caret_stays_in_place() {
        let caret = Caret {
            line: 1,
            letter: MAX_RUN_LETTERS + 5,
        };
        let text = ReadableText {
            lines: vec!["é a".to_owned(), "x".repeat(MAX_RUN_LETTERS + 10)],
            caret,
            anchor: caret,
        };
        let update = tree_of(vec![part(1, PartKind::Document(text))], Some(1));
        let document = node(&update, NodeId(1));
        assert_eq!(document.children().len(), 3);
        let first = node(&update, run_id(1, 0, 0));
        assert_eq!(first.value(), Some("é a\n"));
        assert_eq!(first.word_starts(), [0, 2]);
        let place = document.text_selection().expect("there is a caret").focus;
        assert_eq!((place.node, place.character_index), (run_id(1, 1, 1), 5));
    }
}
