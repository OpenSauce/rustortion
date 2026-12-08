//! Pure list logic for the NAM browser: the folder tree, the filter, and visible rows.
//!
//! One tree serves both list modes: a model leaf carries its rate (`R = u32`), an IR leaf
//! carries `()`, since IRs are resampled (LS-4).

use std::collections::HashSet;
use std::hash::BuildHasher;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node<R> {
    /// `path` is the folder's full path from the root, e.g. "Pack/Deep".
    Folder {
        label: String,
        path: String,
        children: Vec<Self>,
    },
    /// `key` is the full stored name; `label` the row's text for its last segment.
    Model {
        label: String,
        key: String,
        rate_hz: R,
    },
}

/// The models list's tree: each leaf holds the model's rate.
pub type ModelNode = Node<u32>;
/// The IRs list's tree: leaves hold no rate.
pub type IrNode = Node<()>;

impl<R> Node<R> {
    fn label(&self) -> &str {
        match self {
            Self::Folder { label, .. } | Self::Model { label, .. } => label,
        }
    }
}

/// A row to draw; `R` is the leaf payload as in [`Node`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListRow<R = u32> {
    Folder {
        depth: usize,
        label: String,
        path: String,
        open: bool,
    },
    /// `folder` is set only while filtering, so the flat list can show where a match lives.
    Model {
        depth: usize,
        label: String,
        key: String,
        folder: Option<String>,
        rate_hz: R,
    },
}

/// The last path segment of a registry key.
pub fn leaf_label(key: &str) -> &str {
    key.rsplit('/').next().unwrap_or(key)
}

/// Everything before the last '/', or `None` for a loose file.
pub fn folder_of(key: &str) -> Option<&str> {
    key.rsplit_once('/').map(|(folder, _)| folder)
}

/// An IR file's name as its row shows it: a trailing `.wav`, in any case, dropped (LS-4).
pub fn ir_label(file: &str) -> &str {
    file.len()
        .checked_sub(4)
        .and_then(|cut| file.get(cut..).map(|ext| (cut, ext)))
        .filter(|(_, ext)| ext.eq_ignore_ascii_case(".wav"))
        .map_or(file, |(cut, _)| &file[..cut])
}

/// Group registry keys into a folder tree. Folders and loose files sort together
/// by name, ignoring case, at every level.
pub fn model_tree(entries: &[(String, u32)]) -> Vec<ModelNode> {
    build_tree(
        entries.iter().map(|(key, rate)| (key, *rate)),
        str::to_owned,
    )
}

/// The IR names as a folder tree, split at `/` as [`model_tree`]; labels drop `.wav`.
pub fn ir_tree(names: &[String]) -> Vec<IrNode> {
    build_tree(names.iter().map(|name| (name, ())), |file| {
        ir_label(file).to_owned()
    })
}

/// `leaf` turns a key's last segment into its row's label.
fn build_tree<'a, R>(
    entries: impl Iterator<Item = (&'a String, R)>,
    leaf: impl Fn(&str) -> String,
) -> Vec<Node<R>> {
    let mut root = Vec::new();
    for (key, rate_hz) in entries {
        let mut segments = key.split('/').peekable();
        let mut level = &mut root;
        let mut path = String::new();
        let mut depth = 0;
        while let Some(segment) = segments.next() {
            if segments.peek().is_none() {
                level.push(Node::Model {
                    label: leaf(segment),
                    key: key.clone(),
                    rate_hz,
                });
                break;
            }
            if depth > 0 {
                path.push('/');
            }
            path.push_str(segment);
            depth += 1;
            let position = level
                .iter()
                .position(|node| matches!(node, Node::Folder { path: p, .. } if *p == path))
                .unwrap_or_else(|| {
                    level.push(Node::Folder {
                        label: segment.to_owned(),
                        path: path.clone(),
                        children: Vec::new(),
                    });
                    level.len() - 1
                });
            let Node::Folder { children, .. } = &mut level[position] else {
                unreachable!("position was found by matching a Folder");
            };
            level = children;
        }
    }
    sort_tree(&mut root);
    root
}

fn sort_tree<R>(nodes: &mut [Node<R>]) {
    nodes.sort_by_cached_key(|node| node.label().to_lowercase());
    for node in nodes {
        if let Node::Folder { children, .. } = node {
            sort_tree(children);
        }
    }
}

/// Case-insensitive substring match on the full key. `filter` is matched literally.
pub fn matches_filter(key: &str, filter: &str) -> bool {
    key.to_lowercase().contains(&filter.to_lowercase())
}

/// The rows to draw: the tree honouring open folders, or a flat list of matches
/// while a filter is set. `loaded` (the loaded model, the selected IR) opens its folders.
pub fn visible_rows<R: Clone, S: BuildHasher>(
    tree: &[Node<R>],
    filter: &str,
    open_folders: &HashSet<String, S>,
    loaded: Option<&str>,
) -> Vec<ListRow<R>> {
    let filter = filter.trim();
    let mut rows = Vec::new();
    if filter.is_empty() {
        push_tree(tree, 0, open_folders, loaded, &mut rows);
    } else {
        push_matches(tree, filter, &mut rows);
    }
    rows
}

fn push_tree<R: Clone, S: BuildHasher>(
    nodes: &[Node<R>],
    depth: usize,
    open_folders: &HashSet<String, S>,
    loaded: Option<&str>,
    rows: &mut Vec<ListRow<R>>,
) {
    for node in nodes {
        match node {
            Node::Folder {
                label,
                path,
                children,
            } => {
                let open = open_folders.contains(path)
                    || loaded.is_some_and(|key| {
                        key.strip_prefix(path.as_str())
                            .is_some_and(|rest| rest.starts_with('/'))
                    });
                rows.push(ListRow::Folder {
                    depth,
                    label: label.clone(),
                    path: path.clone(),
                    open,
                });
                if open {
                    push_tree(children, depth + 1, open_folders, loaded, rows);
                }
            }
            Node::Model {
                label,
                key,
                rate_hz,
            } => rows.push(ListRow::Model {
                depth,
                label: label.clone(),
                key: key.clone(),
                folder: None,
                rate_hz: rate_hz.clone(),
            }),
        }
    }
}

fn push_matches<R: Clone>(nodes: &[Node<R>], filter: &str, rows: &mut Vec<ListRow<R>>) {
    for node in nodes {
        match node {
            Node::Folder { children, .. } => push_matches(children, filter, rows),
            Node::Model {
                label,
                key,
                rate_hz,
            } => {
                if matches_filter(key, filter) {
                    rows.push(ListRow::Model {
                        depth: 0,
                        label: label.clone(),
                        key: key.clone(),
                        folder: folder_of(key).map(str::to_owned),
                        rate_hz: rate_hz.clone(),
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(keys: &[&str]) -> Vec<(String, u32)> {
        keys.iter().map(|k| ((*k).to_owned(), 48_000)).collect()
    }
    fn labels(rows: &[ListRow]) -> Vec<&str> {
        rows.iter()
            .map(|r| match r {
                ListRow::Folder { label, .. } | ListRow::Model { label, .. } => label.as_str(),
            })
            .collect()
    }

    #[test]
    fn model_tree_groups_keys_by_folder_and_sorts_ignoring_case() {
        let tree = model_tree(&entries(&[
            "Pack/Deep/leaf",
            "Pack/inner",
            "alpha",
            "Zeta/one",
            "beta",
            "Pack",
        ]));
        let top: Vec<&str> = tree.iter().map(ModelNode::label).collect();
        assert_eq!(top, ["alpha", "beta", "Pack", "Pack", "Zeta"]);
        let ModelNode::Folder { path, children, .. } = &tree[2] else {
            panic!("expected the Pack folder")
        };
        assert_eq!(path, "Pack");
        let ModelNode::Folder {
            path: deep,
            children: deep_children,
            ..
        } = &children[0]
        else {
            panic!("expected Deep")
        };
        assert_eq!(deep, "Pack/Deep");
        assert_eq!(
            deep_children[0],
            ModelNode::Model {
                label: "leaf".into(),
                key: "Pack/Deep/leaf".into(),
                rate_hz: 48_000
            }
        );
    }

    #[test]
    fn leaf_label_and_folder_of_split_a_key() {
        assert_eq!(leaf_label("Pack/Deep/leaf"), "leaf");
        assert_eq!(leaf_label("alpha"), "alpha");
        assert_eq!(folder_of("Pack/Deep/leaf"), Some("Pack/Deep"));
        assert_eq!(folder_of("alpha"), None);
    }

    #[test]
    fn filter_is_a_literal_case_insensitive_substring() {
        assert!(matches_filter(
            "S-[AMP] 020W BOLD CLEAN Clean-Blues #01 (Factory)",
            "[amp]"
        ));
        assert!(matches_filter(
            "S-[AMP] 020W BOLD CLEAN Clean-Blues #01 (Factory)",
            "#01 ("
        ));
        assert!(matches_filter("Boosted-6505+-A2-Chugs-FullRig", "6505+"));
        assert!(matches_filter("Pack/Deluxe Reverb", "pack/del"));
        assert!(matches_filter("合集/失真 高增益", "高增益"));
        assert!(!matches_filter("Deluxe Reverb", ".*"));
        assert!(!matches_filter("Deluxe Reverb", "bassman"));
    }

    #[test]
    fn collapsed_folders_hide_their_models() {
        let tree = model_tree(&entries(&["Pack/a", "Pack/b", "loose"]));
        let rows = visible_rows(&tree, "", &HashSet::new(), None);
        assert_eq!(labels(&rows), ["loose", "Pack"]);
        assert!(matches!(
            &rows[1],
            ListRow::Folder {
                open: false,
                depth: 0,
                ..
            }
        ));
    }

    #[test]
    fn opened_folders_show_their_models_one_level_in() {
        let tree = model_tree(&entries(&["Pack/a", "Pack/b", "loose"]));
        let open = HashSet::from(["Pack".to_owned()]);
        let rows = visible_rows(&tree, "", &open, None);
        assert_eq!(labels(&rows), ["loose", "Pack", "a", "b"]);
        assert!(matches!(
            &rows[2],
            ListRow::Model {
                depth: 1,
                folder: None,
                ..
            }
        ));
    }

    #[test]
    fn the_folders_holding_the_loaded_model_are_open_without_being_asked() {
        let tree = model_tree(&entries(&["Pack/Deep/leaf", "Pack/other", "Zeta/one"]));
        let rows = visible_rows(&tree, "", &HashSet::new(), Some("Pack/Deep/leaf"));
        assert_eq!(labels(&rows), ["Pack", "Deep", "leaf", "other", "Zeta"]);
    }

    #[test]
    fn filtering_flattens_the_tree_and_says_where_each_match_lives() {
        let tree = model_tree(&entries(&["Pack/Deluxe", "Deluxe Reverb", "Pack/Bassman"]));
        let rows = visible_rows(&tree, "  DELUXE ", &HashSet::new(), None);
        assert_eq!(
            rows,
            [
                ListRow::Model {
                    depth: 0,
                    label: "Deluxe Reverb".into(),
                    key: "Deluxe Reverb".into(),
                    folder: None,
                    rate_hz: 48_000
                },
                ListRow::Model {
                    depth: 0,
                    label: "Deluxe".into(),
                    key: "Pack/Deluxe".into(),
                    folder: Some("Pack".into()),
                    rate_hz: 48_000
                },
            ]
        );
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|&n| n.to_owned()).collect()
    }

    #[test]
    fn ir_labels_drop_a_trailing_wav_in_any_case_and_nothing_else() {
        assert_eq!(ir_label("sm57-right-01.wav"), "sm57-right-01");
        assert_eq!(ir_label("V30 Blend.WAV"), "V30 Blend");
        assert_eq!(ir_label("Room.Wav"), "Room");
        assert_eq!(ir_label("4x12-classic"), "4x12-classic");
        assert_eq!(ir_label("wav"), "wav");
        assert_eq!(ir_label(".wav"), "");
        assert_eq!(ir_label("my.wav.bak"), "my.wav.bak");
        // A multi-byte name shorter than the suffix, and one whose cut is not a char boundary.
        assert_eq!(ir_label("箱"), "箱");
        assert_eq!(ir_label("箱ab"), "箱ab");
        assert_eq!(ir_label("箱体.wav"), "箱体");
    }

    #[test]
    fn the_ir_tree_splits_at_slashes_and_drops_wav_from_labels_only() {
        let tree = ir_tree(&names(&[
            "Jesterdyne/Engl/sm57-right-01.wav",
            "Jesterdyne/AX1500g/4x12-classic",
            "Misc/Small Room 2x12",
        ]));
        let open = HashSet::from(["Jesterdyne".to_owned(), "Jesterdyne/Engl".to_owned()]);
        let rows = visible_rows(&tree, "", &open, None);
        assert_eq!(
            rows,
            [
                ListRow::Folder {
                    depth: 0,
                    label: "Jesterdyne".into(),
                    path: "Jesterdyne".into(),
                    open: true
                },
                ListRow::Folder {
                    depth: 1,
                    label: "AX1500g".into(),
                    path: "Jesterdyne/AX1500g".into(),
                    open: false
                },
                ListRow::Folder {
                    depth: 1,
                    label: "Engl".into(),
                    path: "Jesterdyne/Engl".into(),
                    open: true
                },
                ListRow::Model {
                    depth: 2,
                    label: "sm57-right-01".into(),
                    key: "Jesterdyne/Engl/sm57-right-01.wav".into(),
                    folder: None,
                    rate_hz: ()
                },
                ListRow::Folder {
                    depth: 0,
                    label: "Misc".into(),
                    path: "Misc".into(),
                    open: false
                },
            ]
        );
    }

    #[test]
    fn the_selected_irs_folders_open_and_the_rest_stay_closed() {
        let tree = ir_tree(&names(&["A/B/one", "A/two", "C/three"]));
        let rows = visible_rows(&tree, "", &HashSet::new(), Some("A/B/one"));
        assert_eq!(labels_of(&rows), ["A", "B", "one", "two", "C"]);
        // Not on this machine: its folders still open, but no leaf is it.
        let rows = visible_rows(&tree, "", &HashSet::new(), Some("C/gone"));
        assert_eq!(labels_of(&rows), ["A", "C", "three"]);
        assert!(
            !rows
                .iter()
                .any(|r| matches!(r, ListRow::Model { key, .. } if key == "C/gone"))
        );
    }

    #[test]
    fn filtering_irs_gives_flat_rows_with_their_folder() {
        let tree = ir_tree(&names(&["Jesterdyne/Engl/sm57-right-01.wav", "Misc/sm7"]));
        let rows = visible_rows(&tree, "SM", &HashSet::new(), None);
        assert_eq!(
            rows,
            [
                ListRow::Model {
                    depth: 0,
                    label: "sm57-right-01".into(),
                    key: "Jesterdyne/Engl/sm57-right-01.wav".into(),
                    folder: Some("Jesterdyne/Engl".into()),
                    rate_hz: ()
                },
                ListRow::Model {
                    depth: 0,
                    label: "sm7".into(),
                    key: "Misc/sm7".into(),
                    folder: Some("Misc".into()),
                    rate_hz: ()
                },
            ]
        );
    }

    fn labels_of<R>(rows: &[ListRow<R>]) -> Vec<&str> {
        rows.iter()
            .map(|r| match r {
                ListRow::Folder { label, .. } | ListRow::Model { label, .. } => label.as_str(),
            })
            .collect()
    }

    #[test]
    fn malformed_keys_do_not_panic_and_keep_their_key() {
        let tree = model_tree(&entries(&["a//b", "c/", "/d"]));
        let rows = visible_rows(&tree, "b", &HashSet::new(), None);
        assert!(matches!(&rows[0], ListRow::Model { key, .. } if key == "a//b"));
    }
}
