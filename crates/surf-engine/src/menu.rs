//! Context menus. Windowless CEF draws no menus of its own: CEF reports
//! what was right-clicked ([`ContextMenu`]) and the UI shows its own menu,
//! then acts through [`crate::WebView`] methods.

use cef::*;
use gtk::glib;

use crate::webview::WebView;

/// What a right-click hit, in the view's coordinates.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContextMenu {
    pub x: i32,
    pub y: i32,
    pub page_url: String,
    pub frame_url: String,
    /// The link under the pointer.
    pub link_url: Option<String>,
    /// An image, video or audio element's source.
    pub media: Option<Media>,
    /// Selected text (empty when nothing is selected).
    pub selection: String,
    /// In a text field or another editable element.
    pub editable: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    pub can_cut: bool,
    pub can_copy: bool,
    pub can_paste: bool,
    pub can_delete: bool,
    pub can_select_all: bool,
    /// The word under the pointer, when it is misspelled, and what it may
    /// have meant.
    pub misspelled: Option<String>,
    pub suggestions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Video,
    Audio,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Media {
    pub kind: MediaKind,
    pub source_url: String,
}

fn text(s: CefStringUserfree) -> String {
    CefString::from(&s).to_string()
}

fn non_empty(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

impl ContextMenu {
    fn from_params(params: &ContextMenuParams) -> Self {
        use sys::cef_context_menu_edit_state_flags_t as E;
        use sys::cef_context_menu_media_type_t as M;
        let flags = params.edit_state_flags().as_ref().0;
        let has = |f: E| flags & f.0 != 0;
        let kind = match *params.media_type().as_ref() {
            M::CM_MEDIATYPE_IMAGE => Some(MediaKind::Image),
            M::CM_MEDIATYPE_VIDEO => Some(MediaKind::Video),
            M::CM_MEDIATYPE_AUDIO => Some(MediaKind::Audio),
            _ => None,
        };
        let source_url = text(params.source_url());
        let media = kind.filter(|_| !source_url.is_empty()).map(|kind| Media { kind, source_url });
        Self {
            x: params.xcoord(),
            y: params.ycoord(),
            page_url: text(params.page_url()),
            frame_url: text(params.frame_url()),
            link_url: non_empty(text(params.link_url())),
            media,
            selection: text(params.selection_text()),
            editable: params.is_editable() != 0,
            can_undo: has(E::CM_EDITFLAG_CAN_UNDO),
            can_redo: has(E::CM_EDITFLAG_CAN_REDO),
            can_cut: has(E::CM_EDITFLAG_CAN_CUT),
            can_copy: has(E::CM_EDITFLAG_CAN_COPY),
            can_paste: has(E::CM_EDITFLAG_CAN_PASTE),
            can_delete: has(E::CM_EDITFLAG_CAN_DELETE),
            can_select_all: has(E::CM_EDITFLAG_CAN_SELECT_ALL),
            misspelled: non_empty(text(params.misspelled_word())),
            suggestions: {
                let mut list = CefStringList::new();
                params.dictionary_suggestions(Some(&mut list));
                crate::media::string_list(&mut list)
            },
        }
    }
}

pub(crate) fn handler(view: glib::WeakRef<WebView>) -> ContextMenuHandler {
    SurfContextMenuHandler::new(view)
}

wrap_context_menu_handler! {
    struct SurfContextMenuHandler {
        view: glib::WeakRef<WebView>,
    }

    impl ContextMenuHandler {
        fn run_context_menu(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            params: Option<&mut ContextMenuParams>,
            _model: Option<&mut MenuModel>,
            callback: Option<&mut RunContextMenuCallback>,
        ) -> ::std::os::raw::c_int {
            // CEF's own menu is never shown; the UI runs one and acts itself.
            if let Some(callback) = callback {
                callback.cancel();
            }
            if let (Some(view), Some(params)) = (self.view.upgrade(), params) {
                view.show_context_menu(ContextMenu::from_params(params));
            }
            1
        }
    }
}
