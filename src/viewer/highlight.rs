//! The editors' syntax highlighter: gpui-component's tree-sitter highlighter,
//! fed so that injected languages are never dropped.
//!
//! gpui-component's own adapter gives every injected layer a fixed 20 ms
//! parse budget, even on its background thread, and drops a layer that runs
//! over. Markdown's inline layer (bold, italics, code spans, links) is one
//! layer over the whole document, so from roughly 30 KB of Markdown it was
//! dropped and nothing was bold. Here a parse that doesn't finish within the
//! main thread's short budget is redone off the main thread with no budget,
//! then swapped in. codey's editors are read-only, so text only changes when
//! a file is (re)loaded, and a full parse per change is enough.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::input::{FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter, InputHighlighterFactory, Rope};
use gpui_kit::component::highlighter::{LanguageRegistry, SyntaxHighlighter};

use super::*;

/// How long a parse may hold the main thread before it moves to the
/// background, as in gpui-component's adapter.
const SYNC_PARSE_TIMEOUT: Duration = Duration::from_millis(2);
/// Larger text always parses in the background.
const SYNC_PARSE_MAX_BYTES: usize = 256 * 1024;

/// Makes codey's highlighter for every language gpui-component knows.
pub(super) fn highlighter_factory() -> InputHighlighterFactory {
    Rc::new(|language: &str| {
        LanguageRegistry::singleton().language(language).is_some_and(|l| l.has_grammar()).then(|| {
            Box::new(Highlighter { inner: Rc::new(RefCell::new(SyntaxHighlighter::new(language))), parse: Rc::default() })
                as Box<dyn InputHighlighter>
        })
    })
}

struct Highlighter {
    inner: Rc<RefCell<SyntaxHighlighter>>,
    /// The background parse of the latest text; replacing it drops the older one.
    parse: Rc<RefCell<Option<Task<()>>>>,
}

impl InputHighlighter for Highlighter {
    fn language(&self) -> SharedString {
        self.inner.borrow().language().clone()
    }

    fn update(&mut self, _: Option<InputEdit>, text: &Rope, _: bool, window: &mut Window, cx: &mut Context<EditorState>) {
        let language = self.language();
        // Small text that parses quickly, layers and all, is done here.
        if text.len() <= SYNC_PARSE_MAX_BYTES {
            let mut quick = SyntaxHighlighter::new(&language);
            let started = std::time::Instant::now();
            if quick.update(None, text, Some(SYNC_PARSE_TIMEOUT)) && started.elapsed() < SYNC_PARSE_TIMEOUT {
                *self.inner.borrow_mut() = quick;
                self.parse.borrow_mut().take();
                return;
            }
        }
        // Otherwise, or if the layers took long enough that one may have been
        // dropped, parse again in the background with no budget. The old
        // highlighting stays until then.
        let inner = self.inner.clone();
        let text = text.clone();
        let task = cx.spawn_in(window, async move |editor, cx| {
            let parsed = cx
                .background_spawn(async move {
                    let mut full = SyntaxHighlighter::new(&language);
                    full.update(None, &text, None);
                    full
                })
                .await;
            *inner.borrow_mut() = parsed;
            let _ = editor.update(cx, |_, cx| cx.notify());
        });
        self.parse.borrow_mut().replace(task);
    }

    fn styles(&self, range: &Range<usize>, resolver: &dyn HighlightStyleResolver) -> Vec<(Range<usize>, HighlightStyle)> {
        self.inner.borrow().styles(range, resolver)
    }

    /// Folding is off in codey's editors.
    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        Vec::new()
    }
}
