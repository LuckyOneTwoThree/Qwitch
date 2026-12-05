use std::collections::{HashMap, HashSet};

/// 把用户保存的顺序与当前默认顺序合并，得到某个方向的最终展示顺序。
///
/// 规则：
/// - 已保存且当前仍存在的插件，按保存顺序排在前面；
/// - 新增 / 未保存过的插件，按默认顺序追加到末尾；
/// - 已不存在的插件直接忽略。
///
/// 这样升级新增内置插件时不会丢用户排序，卸载插件也不会留下空洞。
pub fn merge_order(default_ids: &[String], stored_ids: &[String]) -> Vec<String> {
    let available: HashSet<&str> = default_ids.iter().map(String::as_str).collect();
    let mut seen = HashSet::new();
    let mut merged = Vec::with_capacity(default_ids.len());

    for id in stored_ids {
        if available.contains(id.as_str()) && seen.insert(id.as_str()) {
            merged.push(id.clone());
        }
    }
    for id in default_ids {
        if seen.insert(id.as_str()) {
            merged.push(id.clone());
        }
    }
    merged
}

/// 计算每个插件在某个方向的展示位次（0 起）。
pub fn order_index(default_ids: &[String], stored_ids: &[String]) -> HashMap<String, u32> {
    merge_order(default_ids, stored_ids)
        .into_iter()
        .enumerate()
        .map(|(index, id)| (id, index as u32))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn empty_stored_order_keeps_default() {
        let default = ids(&["trae_cn", "workbuddy", "qoder_cn"]);
        assert_eq!(merge_order(&default, &[]), default);
    }

    #[test]
    fn stored_order_wins_and_new_plugins_append() {
        let default = ids(&["trae_cn", "workbuddy", "qoder_cn", "new_plugin"]);
        let stored = ids(&["qoder_cn", "trae_cn", "removed_plugin"]);
        assert_eq!(
            merge_order(&default, &stored),
            ids(&["qoder_cn", "trae_cn", "workbuddy", "new_plugin"])
        );
    }

    #[test]
    fn duplicated_stored_ids_are_deduplicated() {
        let default = ids(&["a", "b", "c"]);
        let stored = ids(&["c", "c", "a"]);
        assert_eq!(merge_order(&default, &stored), ids(&["c", "a", "b"]));
    }

    #[test]
    fn order_index_matches_merged_order() {
        let default = ids(&["a", "b", "c"]);
        let stored = ids(&["b"]);
        let index = order_index(&default, &stored);
        assert_eq!(index.get("b"), Some(&0));
        assert_eq!(index.get("a"), Some(&1));
        assert_eq!(index.get("c"), Some(&2));
    }
}
