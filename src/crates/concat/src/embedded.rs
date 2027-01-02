// SPDX-License-Identifier: AGPL-3.0-or-later

//! 在宿主的主线程中运行完整的剪辑界面，窗口和事件循环由宿主管理

mod surface;

use std::cell::Cell;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use i_slint_core::input::{InternalKeyEvent, KeyEventType};
pub use i_slint_core::items::BuiltInMouseCursor as Cursor;
pub use i_slint_core::window::InputMethodProperties as InputMethod;
pub use slint::LogicalPosition as Point;
pub use slint::platform::{Key, PointerEventButton as Button, WindowEvent as Event};
use slint::{ComponentHandle, LogicalSize, PhysicalSize};
use surface::{Backend, Surface};

pub use super::host::{PROJECT_METADATA, TemplateMetadata};
pub use super::ui::{HostBar, HostColors};
pub use super::words::{Words, install as set_words};
use super::{App, Host, MediaMsg, Msg, SafeStart, Shell, Theme, build_editor, i18n, sweep_readers};
pub use concat_host::packs::serve as set_library;
pub use slint::Color;

/// 顶栏操作交给宿主窗口处理
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    /// 保存工程并返回宿主
    Back,
    /// 打开当前项目的素材库
    Media,
    /// 切换当前方案下的本机工程
    Projects,
    /// 模板生成的工程交回宿主管理
    OpenProject(PathBuf),
    /// 发布当前序列或取消发布
    Publish,
    /// 拖动宿主窗口
    MoveWindow,
    /// 切换宿主窗口最大化状态
    ZoomWindow,
    /// 最小化宿主窗口
    MinimizeWindow,
    /// 向宿主请求关闭窗口
    CloseWindow,
}

thread_local! {
    static REQUEST: Cell<Option<Action>> = const { Cell::new(None) };
}

fn request_close() {
    REQUEST.set(Some(Action::Back));
}

/// 宿主在单实例检测和界面启动前处理后台任务
pub fn worker(args: &[String]) -> Option<i32> {
    match args {
        [flag] if flag == concat_media::encode::apart::FLAG => {
            concat_media::encode::apart::answer();
            Some(0)
        }
        [flag, job] if flag == concat_worker::FLAG => {
            let table = [
                concat_worker::entry::<concat_host::export_apart::Export>(),
                concat_worker::entry::<concat_speech::apart::Transcribe>(),
                concat_worker::entry::<concat_speech::apart::Speak>(),
            ];
            Some(concat_worker::serve(&table, job))
        }
        _ => None,
    }
}

/// 物理像素，按行紧密排列
pub struct Frame {
    /// 宽度
    pub width: u32,
    /// 高度
    pub height: u32,
    /// BGRA 像素
    pub bytes: Vec<u8>,
}

/// 由客户端绘制窗口按钮时，按窗口管理器的能力显示
#[derive(Clone, Copy)]
pub struct WindowButtons {
    /// 窗口管理器支持最小化
    pub minimize: bool,
    /// 窗口管理器支持最大化
    pub maximize: bool,
    /// 当前窗口已最大化，按钮用于还原
    pub maximized: bool,
}

/// 一个应用复用一个实例，在同一界面中切换工程
pub struct Editor {
    app: App,
    surface: Rc<Surface>,
    shell: Rc<Shell>,
    _sweep: slint::Timer,
}

impl Editor {
    /// 初始化引擎、原版面板、菜单和回调
    pub fn new(root: &Path, metadata: TemplateMetadata) -> Result<Self, String> {
        let (surface, gpu) = Surface::new();
        let mut host = Host::start_in(gpu, concat_host::AppDirs::under(root))?;
        host.template_metadata = Some(metadata);
        slint::platform::set_platform(Box::new(Backend(surface.clone())))
            .map_err(|e| e.to_string())?;
        let app =
            build_editor(host, SafeStart::No, false, true, None).map_err(|e| e.to_string())?;
        let shell = super::host::Shell::current().ok_or("Editor unavailable")?;
        app.on_host_back(request_close);
        app.global::<super::ui::HostLink>()
            .on_media(|| REQUEST.set(Some(Action::Media)));
        app.on_host_projects(|| REQUEST.set(Some(Action::Projects)));
        app.on_host_template(|path| REQUEST.set(Some(Action::OpenProject(path.as_str().into()))));
        app.on_host_publish(|| REQUEST.set(Some(Action::Publish)));
        app.on_titlebar_begin_drag(|| REQUEST.set(Some(Action::MoveWindow)));
        app.on_titlebar_toggle_maximize(|| REQUEST.set(Some(Action::ZoomWindow)));
        app.on_titlebar_minimize(|| REQUEST.set(Some(Action::MinimizeWindow)));
        app.on_titlebar_close(|| REQUEST.set(Some(Action::CloseWindow)));
        app.show().map_err(|e| e.to_string())?;
        Ok(Self {
            app,
            shell,
            surface,
            _sweep: sweep_readers(),
        })
    }

    /// 打开宿主选中的方案
    pub fn open(&self, folder: &Path, language: &str, dark: bool) -> Result<(), String> {
        let path = folder.to_str().ok_or("Invalid project path")?;
        {
            let mut studio = self.shell.studio.borrow_mut();
            i18n::select(language, &studio.host.dirs);
            self.app
                .global::<super::I18n>()
                .set_lang(i18n::current().into());
            self.app.global::<Theme>().set_dark(dark);
            studio.open_project_at(path)?;
            studio.media_jump = studio.media_jump.wrapping_add(1);
            studio.sync_library();
        }
        REQUEST.set(None);
        self.publish();
        self.dispatch(Event::WindowActiveChanged(true));
        self.surface.dirty.set(true);
        Ok(())
    }

    fn publish(&self) {
        self.shell.studio.borrow_mut().refresh_art();
        self.shell
            .studio
            .borrow()
            .publish(&self.app, &self.shell.models);
    }

    /// 提交正在编辑的文字，固定本次发布的文档版本
    pub fn snapshot(&self) -> Option<concat_doc::Document<concat_doc::model::Model>> {
        self.app.invoke_blur();
        let mut studio = self.shell.studio.borrow_mut();
        studio.flush_commit();
        studio.pause();
        studio.session.as_ref().map(|session| session.document())
    }

    /// 关闭预览声音
    pub fn silence(&self) {
        self.shell.studio.borrow().host.playback.set_muted(true);
    }

    /// 导入宿主拖入的本地文件
    pub fn import(&self, paths: Vec<PathBuf>) {
        self.shell
            .studio
            .borrow_mut()
            .handle(Msg::Media(MediaMsg::Import(paths)));
        self.publish();
    }

    /// 取本轮窗口事件触发的宿主命令
    pub fn take_action(&self) -> Option<Action> {
        REQUEST.take()
    }

    /// 操作名称、方案标题和发布进度由宿主提供
    pub fn set_bar(&self, bar: HostBar) {
        if self.app.get_host_bar() != bar {
            let strings = self.app.global::<super::I18n>();
            strings.set_host_import_hint(bar.import_hint.clone());
            strings.set_host_timeline_hint(bar.timeline_hint.clone());
            self.app.set_host_bar(bar);
        }
    }

    /// 顶栏第一个元素距窗口左边缘，宿主据此给窗口按钮留位
    pub fn set_lead(&self, lead: f32) {
        self.app.global::<super::ui::HostLink>().set_lead(lead);
    }

    /// 使用系统标题栏时，由系统提供窗口按钮
    pub fn set_window_buttons(&self, buttons: Option<WindowButtons>) {
        self.app.set_own_window_buttons(buttons.is_some());
        if let Some(buttons) = buttons {
            self.app.set_window_minimize_enabled(buttons.minimize);
            self.app.set_window_maximize_enabled(buttons.maximize);
            self.app.set_window_maximized(buttons.maximized);
        }
    }

    /// 应用色板和深浅色模式
    pub fn set_colors(&self, dark: bool, colors: HostColors) {
        let theme = self.app.global::<Theme>();
        if theme.get_host() != colors {
            theme.set_dark(dark);
            theme.set_host(colors);
        }
    }

    /// 空闲时降低宿主的唤醒频率
    pub fn busy(&self) -> bool {
        self.surface.dirty.get()
            || self.surface.pending()
            || self.app.window().has_active_animations()
            || self.shell.studio.borrow().playing
    }

    /// 导出占用当前工程时保持工作区打开
    pub fn exporting(&self) -> bool {
        self.shell.studio.borrow().export.phase == super::ExportPhase::Running
    }

    /// 会话失效时停止本机导出
    pub fn cancel_export(&self) {
        let mut studio = self.shell.studio.borrow_mut();
        if studio.export.phase == super::ExportPhase::Running {
            studio.handle(Msg::Export(crate::panes::export::ExportMsg::Cancel));
        }
    }

    /// 刷新未提交的输入，保存并释放工程锁
    pub fn close(&self) -> Result<(), String> {
        self.app.invoke_blur();
        let mut studio = self.shell.studio.borrow_mut();
        studio.end_typing();
        studio.save_layout(self.app.window());
        studio.close_project()?;
        studio.preview_full = false;
        studio.export.open = false;
        studio.handle(Msg::Settings(crate::panes::settings::SettingsMsg::Close));
        studio.project_sheet.open = false;
        studio.clipboard.clear();
        studio.settings_held = None;
        studio.captions.open = false;
        studio.captions.shown = false;
        studio.captions.clip = None;
        studio.captions.text.clear();
        studio.speech.open = false;
        studio.speech.clip = None;
        studio.speech.text.clear();
        studio.confirm = None;
        studio.open_menu = -1;
        drop(studio);
        self.surface.recycle();
        self.dispatch(Event::WindowActiveChanged(false));
        Ok(())
    }

    /// 逻辑尺寸和宿主窗口的像素比例
    pub fn resize(&self, width: f32, height: f32, scale: f32) {
        let size = LogicalSize::new(width.max(1.), height.max(1.));
        let physical = PhysicalSize::from_logical(size, scale);
        let scaled = self.app.window().scale_factor() != scale;
        if self.surface.size.replace(physical) != physical || scaled {
            if scaled {
                self.dispatch(Event::ScaleFactorChanged {
                    scale_factor: scale,
                });
            }
            self.dispatch(Event::Resized { size });
            self.surface.dirty.set(true);
        }
    }

    /// 宿主定时驱动异步回调和动画
    pub fn tick(&self) {
        for job in self.surface.jobs.try_iter().take(128) {
            job();
        }
        slint::platform::update_timers_and_animations();
    }

    /// 取最近完成的一帧，无变化时不传输像素
    pub fn draw(&self) -> Result<Option<Frame>, String> {
        self.surface.draw()
    }

    /// 转发以编辑区域为原点的窗口事件
    pub fn dispatch(&self, event: Event) {
        if let Event::PointerPressed { position, .. } = &event
            && super::platform::press_misses_focused_input(
                self.app.window(),
                position.x,
                position.y,
            )
        {
            self.app.invoke_blur();
        }
        self.app.window().dispatch_event(event);
    }

    /// 当前光标
    pub fn cursor(&self) -> Cursor {
        self.surface.cursor.get()
    }

    /// 输入框的文本、选区和插入点坐标
    pub fn input(&self) -> Option<InputMethod> {
        self.surface.input.borrow().clone()
    }

    /// 输入法预编辑，选区使用 UTF-8 字节偏移
    pub fn compose(&self, text: &str, selection: Option<Range<i32>>) {
        self.dispatch(Event::internal(InternalKeyEvent {
            event_type: KeyEventType::UpdateComposition,
            preedit_text: text.into(),
            preedit_selection: selection,
            ..Default::default()
        }));
    }

    /// 提交输入法候选词
    pub fn commit(&self, text: &str) {
        let mut event = InternalKeyEvent {
            event_type: KeyEventType::CommitComposition,
            ..Default::default()
        };
        event.key_event.text = text.into();
        self.dispatch(Event::internal(event));
    }

    /// 粘贴前从系统同步文本
    pub fn set_clipboard(&self, text: Option<String>) {
        *self.surface.clipboard.borrow_mut() = text;
    }

    /// 本次操作需要写入系统剪贴板的文本
    pub fn take_copy(&self) -> Option<String> {
        self.surface
            .copied
            .replace(false)
            .then(|| self.surface.clipboard.borrow().clone())
            .flatten()
    }
}
