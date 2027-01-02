// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! What the library lists beside what is on this computer. A shelf shows
//! both alike, and marks the cards of what is not here: a press on the mark
//! fetches that one thing, once, and it stays. A card used before then is
//! fetched first and used as it lands. A shelf's page can fetch everything
//! it shows at once.
//!
//! 预览图在页面首次显示时下载，文字样式与其他素材一样在使用时下载
//!
//! What the library lists is asked for at start and kept, so the shelves
//! are the same with no connection; see `concat_host::packs`.

use concat_host::packs::{self, Item, Missed, Shelf};

use super::*;
use crate::ui::{CardState, LibraryAsk, ShelfAwayData};

/// The Text page's place among the shelves, after `SHELF_KINDS`'.
pub(super) const TEXT: usize = 4;

/// How many things are fetched before the shelves are read again: a few
/// times over a whole library, not for every file.
const A_READING: usize = 24;

type Pixels = slint::SharedPixelBuffer<slint::Rgb8Pixel>;

/// 等待素材下载完成后执行的操作，切换工程或选中其他片段后不再执行
struct Waiting {
    /// 等待的素材
    id: String,
    /// 使用素材时打开的工程
    project: u64,
    /// 使用素材时选中的片段
    selection: Vec<String>,
    /// What to do with a thing once it is here.
    then: Box<dyn FnOnce(&mut Studio)>,
}

/// How asking the library what it has went, this launch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Asked {
    #[default]
    No,
    Under,
    Heard,
    Unheard,
}

/// Why something is fetched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum For {
    /// A card or its mark was pressed.
    Press,
    /// Everything a shelf shows was asked for.
    Bulk,
    /// 打开的工程用到了它，失败时不提示
    Project,
}

/// Everything a shelf shows being fetched: how much of it is here.
#[derive(Clone, Copy, Debug)]
struct Bulk {
    shelf: usize,
    done: usize,
    of: usize,
}

#[derive(Default)]
pub struct Listed {
    /// Everything the library lists, here or not.
    items: Vec<Item>,
    /// The ids of those that are not here.
    away: HashSet<String>,
    /// Those being fetched.
    coming: HashSet<String>,
    /// 没有下载成功的素材与原因
    failed: HashMap<String, Missed>,
    /// 打开过的素材页，序号同 `SHELF_KINDS`
    opened: [bool; 5],
    /// 目录最近一次更新时的界面语言
    language: String,
    /// The cards' pictures, by id: what a card shows until its own is
    /// painted here.
    pictures: HashMap<String, slint::Image>,
    /// The last thing used that was not here, and what was to be done.
    then: Option<Waiting>,
    bulk: Option<Bulk>,
    asked: Asked,
    /// 设置中关闭了在线素材，只列出已下载的
    off: bool,
    /// 素材库最近一次没有响应
    offline: bool,
    /// Goes up when any of the above changes what a shelf shows.
    edition: u64,
    /// What each shelf shows that is not here, and how much that is to
    /// fetch, as last published.
    shown: std::cell::RefCell<[Shown; 5]>,
}

#[derive(Clone, Default)]
struct Shown {
    edition: u64,
    ids: Vec<String>,
    bytes: u64,
}

/// The place of a thing among the shelves; see `Library.views`.
fn place_of(shelf: Shelf) -> usize {
    match shelf {
        Shelf::Filter => 0,
        Shelf::Effect => 1,
        Shelf::Audio => 2,
        Shelf::Transition => 3,
        Shelf::Text => TEXT,
    }
}

impl Listed {
    pub(super) fn edition(&self) -> u64 {
        self.edition
    }

    /// What the shelf shows that is not here, with how each is doing.
    pub(super) fn away(&self, shelf: usize) -> impl Iterator<Item = (&Item, CardState)> {
        self.items
            .iter()
            .filter(move |item| {
                !self.off && place_of(item.shelf) == shelf && self.away.contains(&item.id)
            })
            .map(|item| {
                let state = if self.coming.contains(&item.id) {
                    CardState::Coming
                } else if let Some(why) = self.failed.get(&item.id) {
                    match why {
                        Missed::Unreachable => CardState::Unreachable,
                        Missed::Damaged => CardState::Damaged,
                        Missed::Unkept => CardState::Unkept,
                    }
                } else if self.offline {
                    CardState::Offline
                } else {
                    CardState::Away
                };
                (item, state)
            })
    }

    pub(super) fn picture(&self, id: &str) -> Option<slint::Image> {
        self.pictures.get(id).cloned()
    }

    /// Whether the library has a picture of `id`'s card.
    pub(super) fn draws(&self, id: &str) -> bool {
        self.items
            .iter()
            .any(|item| item.id == id && item.has_picture())
    }

    /// 素材在目录中的名称
    pub(super) fn name(&self, id: &str) -> Option<&str> {
        self.items
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.name.as_str())
    }

    /// 目录中登记的名称、分类与标签是否包含 `query`
    pub(super) fn matches(&self, id: &str, query: &str) -> bool {
        self.items
            .iter()
            .any(|item| item.id == id && finds(item, query))
    }

    fn lists(&self, shelf: usize) -> bool {
        self.items.iter().any(|item| place_of(item.shelf) == shelf)
    }

    /// Notes what a shelf shows that is not here.
    pub(super) fn show(&self, dirs: &concat_host::AppDirs, shelf: usize, ids: Vec<String>) {
        let shown = &mut self.shown.borrow_mut()[shelf];
        if shown.edition == self.edition && shown.ids == ids {
            return;
        }
        let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let items = self
            .items
            .iter()
            .filter(|item| wanted.contains(item.id.as_str()));
        *shown = Shown {
            edition: self.edition,
            bytes: packs::bytes(dirs, items),
            ids,
        };
    }
}

impl Studio {
    /// Asks the library what it has, on the long lane, and brings what is
    /// here already up to its latest version. Once a launch, when the
    /// switch in Settings is turned on, and when a page that has nothing to
    /// show asks again; nothing is asked while the switch is off
    /// (`Preferences::library_sync`), and the shelves go by what was kept.
    pub fn sync_library(&mut self) {
        if self.listed.asked == Asked::Under {
            return;
        }
        let asks = self.prefs.syncs_library();
        self.listed.off = !asks;
        if asks {
            self.listed.asked = Asked::Under;
        }
        self.listed.edition += 1;
        let dirs = self.host.dirs.clone();
        let language = i18n::current();
        self.listed.language.clone_from(&language);
        crate::host::spawn_long(
            move || {
                // What was kept shows at once, before anything is asked.
                let items = packs::listing(&dirs);
                tell_listing(&dirs, items.clone());
                if !asks {
                    return Asked::No;
                }
                let hub = packs::hub();
                let synced = match packs::sync(&hub, &dirs, &language) {
                    Ok(synced) => synced,
                    Err(why) => {
                        log::info!("library: not brought level this launch: {why}");
                        return Asked::Unheard;
                    }
                };
                log::info!(
                    "library: {} packs listed, {} taken",
                    synced.listed,
                    synced.taken
                );
                let items = packs::listing(&dirs);
                tell_listing(&dirs, items.clone());
                let behind = packs::behind(&dirs, &items);
                if !behind.is_empty() {
                    let missed = packs::fetch_items(&hub, &dirs, &behind, &|_, _| {});
                    log::info!(
                        "library: {} brought to their latest version",
                        behind.len() - missed
                    );
                }
                if synced.changed || !behind.is_empty() {
                    tell_arrived(&dirs, &items, true, true);
                }
                Asked::Heard
            },
            |studio, _, _, asked| {
                studio.listed.asked = asked;
                studio.listed.offline = asked == Asked::Unheard;
                studio.listed.edition += 1;
                studio.fetch_card_pictures(false);
                studio.fetch_card_pictures(true);
                // 更新期间换了界面语言
                if studio.listed.language != i18n::current() {
                    studio.sync_library();
                }
            },
        );
    }

    /// Asks again, from a page's own button: pressing it turns the library
    /// on where it was off.
    pub fn ask_library(&mut self) {
        if !self.prefs.syncs_library() {
            self.prefs.library_sync = Some(true);
            self.prefs.save(&self.host.dirs);
        }
        self.sync_library();
    }

    /// 素材页显示时取它的预览图
    pub fn show_library_page(&mut self, shelf: i32) {
        let Some(opened) = usize::try_from(shelf)
            .ok()
            .and_then(|shelf| self.listed.opened.get_mut(shelf))
        else {
            return;
        };
        if !std::mem::replace(opened, true) {
            self.fetch_card_pictures(false);
        }
        self.ask_library_again();
    }

    /// The connection may be back since the library did not answer.
    pub(super) fn ask_library_again(&mut self) {
        if self.listed.asked == Asked::Unheard {
            self.sync_library();
        }
    }

    /// Fetches the cards' pictures, the text styles' or those of whatever
    /// else is not here, the first on the shelves first, and reads those
    /// that came before. 只取打开过的页面的预览图
    pub(super) fn fetch_card_pictures(&mut self, text: bool) {
        if text && !self.text_shelf.is_shown() {
            return;
        }
        let mut items: Vec<Item> = self
            .listed
            .items
            .iter()
            .filter(|item| {
                (item.shelf == Shelf::Text) == text
                    && (text
                        || self.listed.opened[place_of(item.shelf)]
                            && self.listed.away.contains(&item.id))
                    && !self.listed.pictures.contains_key(&item.id)
            })
            .cloned()
            .collect();
        if items.is_empty() {
            if text {
                self.text_pictures_in();
            }
            return;
        }
        items.sort_by_key(|item| item.order);
        let all = self.listed.items.clone();
        let asks = self.prefs.syncs_library();
        let dirs = self.host.dirs.clone();
        crate::host::spawn_long(
            move || {
                let show = |some: &[Item]| show_pictures(&dirs, some);
                let (here, missing): (Vec<Item>, Vec<Item>) = items
                    .into_iter()
                    .partition(|item| item.picture(&dirs).is_some_and(|place| place.is_file()));
                for some in here.chunks(A_READING) {
                    show(some);
                }
                if !asks || missing.is_empty() {
                    return;
                }
                let started = std::time::Instant::now();
                let hub = packs::hub();
                let landed = std::sync::Mutex::new(Vec::new());
                let landed_now = || landed.lock().unwrap_or_else(|held| held.into_inner());
                packs::fetch_pictures(&hub, &dirs, &missing, &all, &|id| {
                    let Some(item) = missing.iter().find(|item| item.id == id) else {
                        return;
                    };
                    let mut landed = landed_now();
                    landed.push(item.clone());
                    if landed.len() >= A_READING {
                        let some = std::mem::take(&mut *landed);
                        drop(landed);
                        show(&some);
                    }
                });
                let rest = std::mem::take(&mut *landed_now());
                show(&rest);
                log::info!(
                    "library: {} cards' pictures asked for, done in {:.1} s",
                    missing.len(),
                    started.elapsed().as_secs_f32()
                );
            },
            move |studio, _, _, ()| {
                if text {
                    studio.text_pictures_in();
                }
            },
        );
    }

    /// The styles' pictures are as many as there will be: those left
    /// without one are painted here.
    fn text_pictures_in(&mut self) {
        self.text_shelf.pictured = true;
        self.paint_text_cards();
    }

    /// 补齐打开的工程用到而本机没有的素材与字体
    pub(super) fn fetch_project_assets(&mut self) {
        self.fetch_project_fonts();
        if self.session.is_none() || !self.prefs.syncs_library() {
            return;
        }
        let ids: Vec<String> = self
            .doc()
            .packages()
            .into_iter()
            .filter(|id| !answered(id))
            .map(str::to_owned)
            .collect();
        self.fetch_listed(&ids, For::Project);
    }

    /// Fetches the library's fonts the open project is set in and this
    /// computer lacks, as when it was made on another one. Until they are
    /// here its titles are drawn in a plain face.
    pub(super) fn fetch_project_fonts(&mut self) {
        if self.session.is_none() || !self.prefs.syncs_library() || self.listed.items.is_empty() {
            return;
        }
        let missing: Vec<String> = self
            .doc()
            .fonts
            .iter()
            .map(|font| font.path.clone())
            .filter(|path| !path.is_empty() && !std::path::Path::new(path).is_file())
            .collect();
        if missing.is_empty() {
            return;
        }
        let dirs = self.host.dirs.clone();
        crate::host::spawn_long(
            move || {
                let hub = packs::hub();
                let came = packs::fetch_fonts(&hub, &dirs, &missing);
                if came > 0 {
                    log::info!("library: {came} of the project's fonts fetched");
                }
                (came > 0).then(|| presets::installed_fonts(&dirs))
            },
            |studio, _, _, fonts| {
                if let Some(fonts) = fonts {
                    studio.fonts_arrived(fonts);
                }
            },
        );
    }

    /// Fonts landed: the picker offers them, and titles that were waiting
    /// for one are painted again in it.
    fn fonts_arrived(&mut self, fonts: Vec<(String, String)>) {
        self.installed_fonts = fonts;
        self.flat = None;
        // Tried without the font, on a document that has not changed since.
        self.titles_tried = None;
        self.request_preview();
    }

    /// Whether `id` is something of the library's that is not here: when it
    /// is, it is fetched, and `then` done once it has come. Only the last
    /// thing asked for this way is: pressing one card and then another
    /// means the other.
    pub(super) fn fetch_first(
        &mut self,
        id: &str,
        then: impl FnOnce(&mut Studio) + 'static,
    ) -> bool {
        if !self.listed.away.contains(id) {
            return false;
        }
        self.wait_for(id, then);
        self.fetch_listed(&[id.to_owned()], For::Press);
        true
    }

    /// `id` 下载完成后执行 `then`，替换先前等待的操作
    fn wait_for(&mut self, id: &str, then: impl FnOnce(&mut Studio) + 'static) {
        self.listed.then = Some(Waiting {
            id: id.to_owned(),
            project: crate::host::project_epoch(),
            selection: self.selection.clone(),
            then: Box::new(then),
        });
    }

    /// Fetches one thing: a press on its card's mark.
    pub fn library_fetch(&mut self, id: &str) {
        self.fetch_listed(&[id.to_owned()], For::Press);
    }

    /// Fetches everything a shelf shows that is not here.
    pub fn library_fetch_all(&mut self, shelf: i32) {
        let Ok(shelf) = usize::try_from(shelf) else {
            return;
        };
        let shown = self.listed.shown.borrow();
        let Some(ids) = shown.get(shelf).map(|shown| shown.ids.clone()) else {
            return;
        };
        drop(shown);
        if self.listed.bulk.is_some() || ids.is_empty() {
            return;
        }
        self.listed.bulk = Some(Bulk {
            shelf,
            done: 0,
            of: ids.len(),
        });
        self.fetch_listed(&ids, For::Bulk);
    }

    /// Fetches a dozen of the library's text styles this computer does not
    /// have, whichever, then does `then`: false when it has none to give.
    pub(super) fn fetch_some_styles(
        &mut self,
        seed: u64,
        then: impl FnOnce(&mut Studio) + 'static,
    ) -> bool {
        const A_DOZEN: usize = 12;
        let away: Vec<&str> = self
            .listed
            .away(TEXT)
            .map(|(item, _)| item.id.as_str())
            .collect();
        // Far enough apart to be of different kinds: they are listed by
        // shelf.
        let step = (away.len() / A_DOZEN).max(1);
        let from = usize::try_from(seed % step as u64).unwrap_or(0);
        let ids: Vec<String> = away
            .iter()
            .skip(from)
            .step_by(step)
            .take(A_DOZEN)
            .map(|id| (*id).to_owned())
            .collect();
        let Some(last) = ids.last() else {
            return false;
        };
        self.wait_for(last, then);
        self.fetch_listed(&ids, For::Press);
        true
    }

    fn fetch_listed(&mut self, ids: &[String], why: For) {
        let listed = &mut self.listed;
        let ids: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let items: Vec<Item> = listed
            .items
            .iter()
            .filter(|item| ids.contains(item.id.as_str()) && listed.away.contains(&item.id))
            .filter(|item| !listed.coming.contains(&item.id))
            .cloned()
            .collect();
        if items.is_empty() {
            return;
        }
        for item in &items {
            listed.failed.remove(&item.id);
            listed.coming.insert(item.id.clone());
        }
        listed.edition += 1;
        let dirs = self.host.dirs.clone();
        // A thread of its own: a press on one card is not to wait for a
        // shelf of others.
        let spawned = std::thread::Builder::new()
            .name("concat library".to_owned())
            .spawn(move || {
                let hub = packs::hub();
                let missed = std::sync::Mutex::new(HashMap::new());
                for some in items.chunks(A_READING) {
                    let gone = packs::fetch_items(&hub, &dirs, some, &|id, done| {
                        if let Err(why) = done {
                            missed
                                .lock()
                                .unwrap_or_else(|held| held.into_inner())
                                .insert(id.to_owned(), why);
                        } else if why == For::Bulk {
                            crate::host::on_ui(|studio, _, _| {
                                if let Some(bulk) = &mut studio.listed.bulk {
                                    bulk.done += 1;
                                }
                            });
                        }
                    });
                    let text = some.iter().any(|item| item.shelf == Shelf::Text);
                    let packages = some.iter().any(|item| item.shelf != Shelf::Text);
                    tell_arrived(&dirs, some, packages, text);
                    // The rest would go the same way.
                    if gone == some.len() {
                        break;
                    }
                }
                let missed = missed.into_inner().unwrap_or_else(|held| held.into_inner());
                crate::host::on_ui(move |studio, _, _| studio.listed_fetched(&items, &missed, why));
            });
        if let Err(error) = spawned {
            log::warn!("library: wanted a thread to fetch on and got none: {error}");
            self.listed.coming.clear();
            self.listed.bulk = None;
        }
    }

    /// A round of fetching is over: why those that did not come are not
    /// here. One never asked for, as the rest had failed, is not in `missed`.
    fn listed_fetched(&mut self, items: &[Item], missed: &HashMap<String, Missed>, why: For) {
        self.listed.edition += 1;
        for item in items {
            self.listed.coming.remove(&item.id);
        }
        if why == For::Bulk {
            self.listed.bulk = None;
        }
        let gone: Vec<(&Item, Missed)> = items
            .iter()
            .filter(|item| self.listed.away.contains(&item.id))
            .map(|item| {
                let why = missed.get(&item.id).copied();
                (item, why.unwrap_or(Missed::Unreachable))
            })
            .collect();
        // 有素材下载成功，说明网络已恢复
        if gone.len() < items.len() {
            self.listed.offline = false;
            self.ask_library_again();
        }
        if why == For::Project {
            return;
        }
        self.listed
            .failed
            .extend(gone.iter().map(|(item, why)| (item.id.clone(), *why)));
        if self
            .listed
            .then
            .as_ref()
            .is_some_and(|waiting| gone.iter().any(|(item, _)| item.id == waiting.id))
        {
            self.listed.then = None;
        }
        let message = match gone.as_slice() {
            [] => return,
            [(one, Missed::Unreachable)] => tf("library.failedOne", &[&one.name]),
            [(one, why)] => tf("host.libraryMissed", &[&one.name, &reason(*why)]),
            _ => tf("library.failedMany", &[&gone.len(), &items.len()]),
        };
        self.notify(&message, true);
    }

    /// 删除已下载的素材，打开的工程用到的重新下载
    pub(crate) fn clear_library(&mut self) {
        let dirs = self.host.dirs.clone();
        if let Err(error) = packs::clear(&dirs) {
            self.notify(&tf("host.libraryClearFailed", &[&error]), true);
        }
        self.listed.pictures.clear();
        self.listed.failed.clear();
        self.text_presets = presets::all(&dirs);
        self.reload_packages(false);
        self.fonts_arrived(presets::installed_fonts(&dirs));
        tell_listing(&dirs, packs::listing(&dirs));
        crate::host::on_ui(|studio, _, _| {
            studio.fetch_card_pictures(false);
            studio.fetch_card_pictures(true);
        });
    }

    /// 打开的工程用到而本机没有的素材与字体
    pub(crate) fn absent(&self) -> Absent {
        let Some(doc) = self.session.as_ref().map(|_| self.doc()) else {
            return Absent::default();
        };
        let packages = doc
            .packages()
            .into_iter()
            .filter(|id| !answered(id))
            .map(|id| {
                let name = self
                    .listed
                    .name(id)
                    .map_or_else(|| label_of(id), str::to_owned);
                (id.to_owned(), name)
            })
            .collect();
        let held = |family: &str| {
            self.installed_fonts
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(family))
        };
        let fonts = doc
            .fonts
            .iter()
            .filter(|font| {
                !font.path.is_empty()
                    && !held(&font.family)
                    && !std::path::Path::new(&font.path).is_file()
            })
            .map(|font| font.family.clone())
            .collect();

        Absent { packages, fonts }
    }

    /// What the pages say of the library: whether it answered, and what of
    /// each shelf is not here.
    pub(super) fn publish_listed(&self, app: &App, models: &Models) {
        let listed = &self.listed;
        let shown = listed.shown.borrow();
        let rows = shown
            .iter()
            .enumerate()
            .map(|(shelf, shown)| {
                let bulk = listed.bulk.filter(|bulk| bulk.shelf == shelf);
                ShelfAwayData {
                    count: shown.ids.len() as i32,
                    size: crate::format::bytes(shown.bytes as f32).into(),
                    done: bulk.map_or(0, |bulk| bulk.done as i32),
                    of: bulk.map_or(0, |bulk| bulk.of as i32),
                }
            })
            .collect();
        sync(&models.library_away, rows);
        // Only a library never heard from is worth a word: one that is
        // listed is on the shelves whether it answers today or not.
        let asked = match listed.asked {
            _ if listed.lists(TEXT) => LibraryAsk::Heard,
            Asked::Heard => LibraryAsk::Heard,
            Asked::Under => LibraryAsk::Asking,
            Asked::Unheard => LibraryAsk::Unheard,
            Asked::No => LibraryAsk::Off,
        };
        let library = app.global::<crate::ui::Library>();
        if library.get_asked() != asked {
            library.set_asked(asked);
        }
    }
}

/// 工程缺少的素材，按标识取名称，以及缺少的字体
#[derive(Default)]
pub(crate) struct Absent {
    packages: std::collections::BTreeMap<String, String>,
    fonts: std::collections::BTreeSet<String>,
}

impl Absent {
    /// 全部名称
    pub(crate) fn names(&self) -> Vec<&str> {
        self.packages
            .values()
            .chain(&self.fonts)
            .map(String::as_str)
            .collect()
    }

    /// 片段 `item` 缺少的素材名称，没有缺少时为空
    pub(super) fn of(&self, item: &model::Item) -> String {
        if self.packages.is_empty() && self.fonts.is_empty() {
            return String::new();
        }
        let links = doc_view::chain(&item.effects)
            .into_iter()
            .chain(doc_view::chain(&item.filters))
            .map(|link| link.package.as_str());
        let own = match &item.content {
            Content::Transition(effect) => Some(effect.package.as_str()),
            _ => None,
        };
        let cut = item.cut_in.as_ref().map(|cut| cut.effect.package.as_str());
        let font = doc_view::title(item)
            .map(|title| title.font_family.trim_matches('"'))
            .and_then(|family| self.fonts.get(family))
            .map(String::as_str);
        let mut names: Vec<&str> = links
            .chain(own)
            .chain(cut)
            .filter_map(|id| self.packages.get(id).map(String::as_str))
            .chain(font)
            .collect();
        names.dedup();
        names.join(&t("host.listComma"))
    }
}

/// 本机有没有这个素材，含仍以旧标识引用的
fn answered(id: &str) -> bool {
    Catalogue::builtin()
        .packages()
        .any(|package| package.answers_to(id))
}

/// 下载失败的原因
fn reason(why: Missed) -> String {
    match why {
        Missed::Unreachable => t("host.libraryUnreachable"),
        Missed::Damaged => t("host.libraryDamaged"),
        Missed::Unkept => t("host.libraryUnkept"),
    }
}

/// Hands the window what the library lists and which of it is not here.
fn tell_listing(dirs: &concat_host::AppDirs, items: Vec<Item>) {
    let here = packs::here(dirs, &items);
    crate::host::on_ui(move |studio, _, _| {
        studio.listed.away = away(&items, &here);
        // 换了界面语言或有新版本的素材改用新的预览图
        let before: HashMap<&str, Option<std::path::PathBuf>> = studio
            .listed
            .items
            .iter()
            .map(|item| (item.id.as_str(), item.picture(&studio.host.dirs)))
            .collect();
        let now: HashMap<&str, Option<std::path::PathBuf>> = items
            .iter()
            .map(|item| (item.id.as_str(), item.picture(&studio.host.dirs)))
            .collect();
        studio
            .listed
            .pictures
            .retain(|id, _| before.get(id.as_str()) == now.get(id.as_str()));
        studio.listed.items = items;
        studio.listed.edition += 1;
        studio.fetch_project_assets();
    });
}

/// Those of `items` neither fetched nor in the app already.
fn away(items: &[Item], here: &HashSet<String>) -> HashSet<String> {
    items
        .iter()
        .filter(|item| {
            !here.contains(&item.id)
                && (item.shelf == Shelf::Text || Catalogue::builtin().get(&item.id).is_none())
        })
        .map(|item| item.id.clone())
        .collect()
}

/// Reads what landed where it is called, hands it to the window, and has
/// done what was waiting for it.
fn tell_arrived(dirs: &concat_host::AppDirs, items: &[Item], packages: bool, text: bool) {
    let here = packs::here(dirs, items);
    if here.is_empty() && !packages {
        return;
    }
    let texts = text.then(|| (presets::all(dirs), presets::installed_fonts(dirs)));
    crate::host::on_ui(move |studio, _, _| {
        if let Some((found, fonts)) = texts {
            studio.text_presets = found;
            studio.fonts_arrived(fonts);
            studio.paint_text_cards();
        }
        if packages {
            studio.reload_packages(false);
            studio.refresh_art();
        }
        for id in &here {
            studio.listed.away.remove(id);
            studio.listed.coming.remove(id);
        }
        studio.listed.edition += 1;
        if let Some(waiting) = studio
            .listed
            .then
            .take_if(|waiting| here.contains(&waiting.id))
            && waiting.project == crate::host::project_epoch()
            && waiting.selection == studio.selection
        {
            (waiting.then)(studio);
        }
    });
}

/// Reads the pictures of `items` that are here and hands them over.
fn show_pictures(dirs: &concat_host::AppDirs, items: &[Item]) {
    let read: Vec<(String, Pixels)> = items
        .iter()
        .filter_map(|item| {
            let place = item.picture(dirs).filter(|place| place.is_file())?;
            match text_shelf::pixels_at(&place) {
                Ok(pixels) => Some((item.id.clone(), pixels)),
                Err(why) => {
                    log::warn!("library: the picture of {} does not read: {why}", item.id);
                    None
                }
            }
        })
        .collect();
    if read.is_empty() {
        return;
    }
    crate::host::on_ui(move |studio, _, _| {
        let read = read
            .into_iter()
            .map(|(id, pixels)| (id, slint::Image::from_rgb8(pixels)));
        studio.listed.pictures.extend(read);
        studio.listed.edition += 1;
    });
}

/// Whether every word of `query`, in lower case, is somewhere in what a
/// thing of the library's is called, is for or is tagged with.
pub(super) fn finds(item: &Item, query: &str) -> bool {
    let about: Vec<String> = [&item.name, &item.category]
        .into_iter()
        .chain(&item.tags)
        .map(|text| text.to_lowercase())
        .collect();
    query
        .split_whitespace()
        .all(|word| about.iter().any(|text| text.contains(word)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A library that lists `things`: an id, the kind of thing, its name
    /// and its shelf. None of it is here.
    fn listing(things: &[(&str, &str, &str, &str)]) -> Listed {
        let sha = "0".repeat(64);
        let packages: Vec<_> = things
            .iter()
            .map(|(id, kind, name, category)| {
                serde_json::json!({
                    "id": id, "kind": kind, "name": name, "category": category,
                    "version": 1, "tags": ["Lobster"],
                    "item": {
                        "path": format!("/api/app/v1/library/doc/library/item/{sha}.json"),
                        "sha256": sha, "bytes": 1000,
                    },
                })
            })
            .collect();
        let items = packs::read(
            serde_json::json!({ "format": 2, "packages": packages })
                .to_string()
                .as_bytes(),
        )
        .expect("a catalogue");
        Listed {
            away: away(&items, &HashSet::new()),
            items,
            ..Listed::default()
        }
    }

    fn view(query: &str) -> LibraryView {
        LibraryView {
            query: query.to_owned(),
            ..LibraryView::default()
        }
    }

    fn shelf(listed: &Listed, view: &LibraryView) -> Vec<(String, CardState)> {
        let (groups, entries) = shelves(
            Some(0),
            SHELF_KINDS[0],
            view,
            &[],
            &std::cell::RefCell::default(),
            &HashMap::new(),
            listed,
            |_| true,
        );
        assert!(groups.iter().any(|group| group == "Seaside"), "its shelf");
        entries
            .into_iter()
            .map(|entry| (entry.id.to_string(), entry.state))
            .collect()
    }

    /// What is not here stands on its shelf among what is, marked, and says
    /// when it is on its way; what the app has already is there once.
    #[test]
    fn a_shelf_shows_what_is_here_and_what_is_not() {
        let mono = "concat.mono";
        assert!(Catalogue::builtin().get(mono).is_some(), "it ships");
        let mut listed = listing(&[
            ("concat.test-tide", "filter", "Tide", "Seaside"),
            ("concat.test-drum", "audio", "Drum", "Seaside"),
            (mono, "filter", "Mono", "Mono"),
        ]);
        let shown = shelf(&listed, &view(""));
        let state = |shown: &[(String, CardState)], id: &str| {
            let found: Vec<_> = shown.iter().filter(|(held, _)| held == id).collect();
            assert!(found.len() < 2, "{id} is there twice");
            found.first().map(|(_, state)| *state)
        };
        assert_eq!(state(&shown, "concat.test-tide"), Some(CardState::Away));
        assert_eq!(state(&shown, mono), Some(CardState::Here));
        assert_eq!(state(&shown, "concat.test-drum"), None, "another shelf's");

        listed.coming.insert("concat.test-tide".to_owned());
        let shown = shelf(&listed, &view(""));
        assert_eq!(state(&shown, "concat.test-tide"), Some(CardState::Coming));
        for query in ["tide", "seaside", "lobster tide"] {
            assert!(state(&shelf(&listed, &view(query)), "concat.test-tide").is_some());
        }
        assert!(state(&shelf(&listed, &view("mountain")), "concat.test-tide").is_none());
    }

    /// How much a shelf has to fetch is what it shows, narrowed as it is.
    #[test]
    fn a_shelf_counts_what_it_shows() {
        let dirs = concat_host::AppDirs::under(std::path::Path::new("no such folder"));
        let mut listed = listing(&[
            ("concat.test-one", "filter", "One", "Neon"),
            ("concat.test-two", "filter", "Two", "Neon"),
        ]);
        let shown = |listed: &Listed| {
            let shown = &listed.shown.borrow()[0];
            (shown.ids.len(), shown.bytes)
        };
        let ids = |some: &[&str]| some.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
        listed.show(&dirs, 0, ids(&["concat.test-one", "concat.test-two"]));
        assert_eq!(shown(&listed), (2, 2000));
        listed.show(&dirs, 0, ids(&["concat.test-two"]));
        assert_eq!(shown(&listed), (1, 1000));
        listed.away.clear();
        listed.edition += 1;
        listed.show(&dirs, 0, Vec::new());
        assert_eq!(shown(&listed), (0, 0));
    }

    /// 未下载的文字样式带标记，失败与没有网络时各有状态
    #[test]
    fn a_text_style_says_how_it_is_doing() {
        let mut listed = listing(&[
            ("concat.test-one", "text", "One", "Neon"),
            ("concat.test-two", "text", "Two", "Neon"),
        ]);
        let states = |listed: &Listed| -> Vec<CardState> {
            listed.away(TEXT).map(|(_, state)| state).collect()
        };
        assert_eq!(states(&listed), [CardState::Away, CardState::Away]);
        listed.coming.insert("concat.test-two".to_owned());
        assert_eq!(states(&listed), [CardState::Away, CardState::Coming]);
        listed.offline = true;
        assert_eq!(states(&listed), [CardState::Offline, CardState::Coming]);
        listed.coming.clear();
        listed
            .failed
            .insert("concat.test-two".to_owned(), Missed::Damaged);
        assert_eq!(states(&listed), [CardState::Offline, CardState::Damaged]);
    }
}
