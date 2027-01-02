// SPDX-License-Identifier: AGPL-3.0-or-later

//! 效果包与文字样式的译名，由宿主提供，没有译名时显示清单里的英文

use std::sync::OnceLock;

use concat_effects::catalogue::Package;

/// 译名的分组
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Words {
    /// 效果、滤镜与转场，按包标识查找
    Pack,
    /// 分类
    Shelf,
    /// 参数
    Knob,
    /// 参数的选项
    Choice,
    /// 调节面板的分组
    Section,
    /// 文字样式
    Look,
}

type Lookup = fn(Words, &str) -> Option<String>;

static LOOKUP: OnceLock<Lookup> = OnceLock::new();

/// 设置宿主的译名，首次调用生效
pub fn install(lookup: Lookup) {
    let _ = LOOKUP.set(lookup);
}

/// `key` 的译名，没有时为 `english`
fn word(kind: Words, key: &str, english: &str) -> String {
    LOOKUP
        .get()
        .and_then(|lookup| lookup(kind, key))
        .unwrap_or_else(|| english.to_owned())
}

/// 以英文为键的译名
pub(crate) fn label(kind: Words, english: &str) -> String {
    word(kind, english, english)
}

/// 效果包的名称
pub(crate) fn pack(package: &Package) -> String {
    word(Words::Pack, package.id(), &package.manifest.effect.name)
}
