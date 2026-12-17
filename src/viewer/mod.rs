//! Everything that touches GPUI, apart from quick open and the walkthrough
//! runner. What a window is opened with is in `crate::config`.
//!
//! - `app`: `run`, the open windows, saving frames and the session;
//! - `keys`: actions, key bindings and menus;
//! - `editor` and `cursor`: what the code editors share, and what is painted
//!   over them;
//! - `file_pane`: one file, or its diff in its place;
//! - `diff_pane`: old and new side by side;
//! - `terminal`: the terminal tab beside the file;
//! - `find_in_files`: the Find in Files panel (⇧⌘F);
//! - `image_view`: an image file, shown in place of the editor;
//! - `highlight`: the editors' syntax highlighter, which never drops an injected language;
//! - `dir_view`: a window's root view, with `dir_view::jumps` for quick open,
//!   symbols, definitions and history.
//!
//! Every submodule starts with `use super::*`, so it sees these imports and
//! the items its siblings share with `pub(super)`.

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;

use gpui_kit::base::actions::{SelectLeft, SelectRight};
use gpui_kit::base::input::{DiagnosticColors, InputEditorStyle, InputHit, InputHitArea};
use gpui_kit::component::{
    ActiveTheme, Icon, IconName, Sizable as _, Theme, h_flex,
    input::{
        Editor, EditorState, Escape, GutterColumn, GutterDecoration, GutterDecorationCollection, GutterStyle, LineDecoration,
        LineDecorationCollection, LineDecorationProvider, MoveLeft, MoveRight, OverviewRulerDecoration, OverviewRulerDecorationCollection,
        OverviewRulerLane, Position, RangeDecoration, RangeDecorationCollection, RangeDecorationStyle, RopeExt as _, Spacer,
        SpacerProvider, TabSize, TextDecoration, TextDecorationCollection,
    },
    list::ListItem,
    resizable::{ResizableState, h_resizable, resizable_panel},
    status_bar::StatusBar,
    tab::{Tab, TabBar},
    tree::{TreeItem, TreeState, tree},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::file::LoadError;
use crate::git::GitError;
use crate::index::{self, Index};
use crate::quick_open::{self, QuickOpen};
use crate::symbols::{self, Symbol};
use crate::{diff, dir, git, handoff, language, link, open, state, vi, watch};

mod app;
mod cursor;
mod diff_pane;
mod dir_view;
mod editor;
mod file_pane;
mod find_in_files;
mod highlight;
mod image_view;
mod keys;
mod terminal;

use crate::config::*;
use app::*;
use cursor::*;
use diff_pane::*;
use dir_view::*;
use editor::*;
use file_pane::*;
use find_in_files::{FindEvent, FindPanel};
use image_view::ShownImage;
use keys::*;
use terminal::{Shell, StatusChanged, TerminalEvent, TerminalView};

#[cfg(feature = "walkthrough")]
pub use app::save_memory;
pub use app::{Memory, Mode, Script, run};
