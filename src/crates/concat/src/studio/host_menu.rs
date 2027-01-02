// SPDX-License-Identifier: AGPL-3.0-or-later
//! 嵌入宿主窗口时顶栏的两个菜单：剪辑选项与智能工具

use crate::dock::{Dock, studio_dock};
use crate::i18n::t;
use crate::keymap;
use crate::panes::Msg;
use crate::panes::captions::CaptionsMsg;
use crate::studio::Studio;
use crate::ui::{Glyph, MenuItemData, MenuRow, PaneKind};

/// 菜单编号，与 `studio-bar.slint` 的 `StudioMenu` 一致
pub const OPTIONS: i32 = 4;
pub const TOOLS: i32 = 5;

/// 面板开关的菜单项
const PANES: [(&str, PaneKind); 6] = [
    ("host-pane-media", PaneKind::Media),
    ("host-pane-preview", PaneKind::Preview),
    ("host-pane-inspector", PaneKind::Inspector),
    ("host-pane-timeline", PaneKind::Timeline),
    ("host-pane-keyframes", PaneKind::Keyframes),
    ("host-pane-speech", PaneKind::Speech),
];

fn pane_label(kind: PaneKind) -> String {
    match kind {
        PaneKind::Media => t("host.material"),
        PaneKind::Preview => t("host.player"),
        PaneKind::Inspector => t("host.params"),
        PaneKind::Timeline => t("paneSwitcher.timeline"),
        PaneKind::Keyframes => t("common.keyframes"),
        PaneKind::Speech => t("speech.textToSpeech"),
    }
}

fn row(id: &str, label: String, glyph: Glyph, shortcut: &str, enabled: bool) -> MenuItemData {
    MenuItemData {
        id: id.into(),
        label: label.into(),
        kind: MenuRow::Action,
        glyph,
        shortcut: shortcut.into(),
        enabled,
        ..Default::default()
    }
}

fn rule() -> MenuItemData {
    MenuItemData {
        kind: MenuRow::Separator,
        ..Default::default()
    }
}

fn group(label: String) -> MenuItemData {
    MenuItemData {
        label: label.into(),
        kind: MenuRow::Label,
        ..Default::default()
    }
}

impl Studio {
    /// 剪辑选项：工程、素材、保存、面板、全屏预览与设置。
    /// 从项目打开时 `standalone` 为否，不提供新建工程
    pub fn host_options(&self, standalone: bool) -> Vec<MenuItemData> {
        let mut rows = Vec::with_capacity(24);
        if standalone {
            rows.push(row("host-new", t("host.newProject"), Glyph::Plus, "", true));
        }
        rows.extend([
            row("host-projects", t("host.projects"), Glyph::Folder, "", true),
            rule(),
            row(
                "import",
                t("studio.importMedia"),
                Glyph::Import,
                &keymap::label(&self.prefs, "import"),
                true,
            ),
            row(
                "import-folder",
                t("mediaBin.importFolder"),
                Glyph::FolderPlus,
                "",
                true,
            ),
            row(
                "add-selected",
                t("studio.addSelectedToTimeline"),
                Glyph::Plus,
                "",
                !self.media.selected.is_empty(),
            ),
            rule(),
            row(
                "save",
                t("studio.save"),
                Glyph::Save,
                &keymap::label(&self.prefs, "save"),
                true,
            ),
            row(
                "template",
                t("studio.saveAsTemplate"),
                Glyph::Slot,
                "",
                true,
            ),
            row(
                "clear-cache",
                t("studio.clearProjectCache"),
                Glyph::Trash,
                "",
                true,
            ),
            rule(),
            group(t("host.panels")),
        ]);
        rows.extend(PANES.iter().map(|(id, kind)| MenuItemData {
            checkable: true,
            checked: self.dock.contains(*kind),
            ..row(id, pane_label(*kind), Glyph::None, "", true)
        }));
        rows.extend([
            row("host-layout", t("host.resetLayout"), Glyph::Reset, "", true),
            rule(),
            row(
                "preview-full",
                t("previewPane.fullScreen"),
                Glyph::FullScreen,
                &keymap::label(&self.prefs, "preview-full"),
                true,
            ),
            row(
                "settings",
                t("studio.settings"),
                Glyph::Nut,
                &keymap::label(&self.prefs, "settings"),
                true,
            ),
        ]);
        rows
    }

    /// 智能工具：自动字幕、文字稿与文字转语音
    pub fn host_tools(&self) -> Vec<MenuItemData> {
        vec![
            row(
                "host-captions",
                t("mediaPane.autoCaptions"),
                Glyph::Captions,
                "",
                true,
            ),
            row(
                "host-transcript",
                t("transcript.transcript"),
                Glyph::Rows,
                "",
                true,
            ),
            row("speech", t("speech.textToSpeech"), Glyph::Volume, "", true),
        ]
    }

    /// 执行只属于嵌入模式的菜单项，返回是否已处理
    pub fn host_action(&mut self, id: &str) -> bool {
        match id {
            "host-layout" => self.dock = studio_dock(),
            "host-captions" => self.handle(Msg::Captions(CaptionsMsg::Open)),
            "host-transcript" => {
                if !self.dock.contains(PaneKind::Media) {
                    crate::add_pane(self, PaneKind::Media);
                }
                self.transcript_jump += 1;
            }
            _ => {
                let Some((_, kind)) = PANES.iter().find(|(pane, _)| *pane == id) else {
                    return false;
                };
                match self.dock.path_of(*kind) {
                    Some(path) if matches!(self.dock, Dock::Split { .. }) => {
                        self.dock.remove_leaf(&path)
                    }
                    Some(_) => {}
                    None => crate::add_pane(self, *kind),
                }
            }
        }
        self.speech_from_dock();
        self.remember_layout_soon();
        true
    }
}
