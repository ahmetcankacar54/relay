//! The model list Claude gives an account, with every version, as Claude Code keeps it beside its
//! settings: `<config>/cache/model-catalog/<organization>-<hash>-<surface>.json`, `cc` for Claude
//! Code in a terminal and `ccd` for the Claude app's own. It is what `/model` and the app's picker
//! show. Relay only reads it.

use std::fs;
use std::io::Read as _;
use std::path::Path;

use serde_json::Value;

use crate::delegate::{is_effort, is_model};
use crate::model::Model;

/// Where the lists are, in a Claude Code config folder.
const FOLDER: &str = "cache/model-catalog";
/// A list is some 20 KB; a file larger than this is not one.
const MAX_FILE: u64 = 4 * 1024 * 1024;
const MAX_MODELS: usize = 60;

/// One saved list.
pub(crate) struct Catalog {
    fetched_at: i64,
    rows: Vec<Row>,
}

struct Row {
    model: Model,
    /// The earliest Claude Code that runs it, where the list says.
    needs: Option<String>,
}

/// The list fetched last among those of the config folders `configs`; with `organization`, only of
/// the lists made for it.
pub(crate) fn newest<'a>(
    configs: impl IntoIterator<Item = (&'a Path, Option<&'a str>)>,
) -> Option<Catalog> {
    configs
        .into_iter()
        .flat_map(|(config, organization)| {
            fs::read_dir(config.join(FOLDER))
                .into_iter()
                .flatten()
                .flatten()
                .filter(move |entry| {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    (name.ends_with("-cc.json") || name.ends_with("-ccd.json"))
                        && organization.is_none_or(|id| {
                            name.strip_prefix(id)
                                .is_some_and(|rest| rest.starts_with('-'))
                        })
                })
                .filter_map(|entry| read(&entry.path()))
        })
        .max_by_key(|catalog| catalog.fetched_at)
}

/// The one fetched last.
pub(crate) fn later_of(lists: impl IntoIterator<Item = Option<Catalog>>) -> Option<Catalog> {
    lists
        .into_iter()
        .flatten()
        .max_by_key(|catalog| catalog.fetched_at)
}

fn read(file: &Path) -> Option<Catalog> {
    // A plain file only: a link or a pipe is not Claude Code's.
    let meta = fs::symlink_metadata(file).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return None;
    }
    let mut text = String::new();
    fs::File::open(file)
        .ok()?
        .take(MAX_FILE)
        .read_to_string(&mut text)
        .ok()?;
    parse(&serde_json::from_str(&text).ok()?)
}

fn parse(file: &Value) -> Option<Catalog> {
    let rows: Vec<Row> = file["catalog"]["config"]["models"]
        .as_array()?
        .iter()
        .filter_map(row)
        .take(MAX_MODELS)
        .collect();
    (!rows.is_empty()).then(|| Catalog {
        fetched_at: file["fetchedAt"].as_i64().unwrap_or(0),
        rows,
    })
}

fn row(listed: &Value) -> Option<Row> {
    let id = listed["id"].as_str().filter(|id| is_model(id))?;
    // One the vendor turned off, or shows to some accounts only and asks not to be passed on.
    if listed["disabled"] == true || listed["confidential"] == true {
        return None;
    }
    let runtime = &listed["runtime"];
    let efforts: Vec<String> = runtime["effort_levels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|effort| is_effort(effort))
        .map(str::to_owned)
        .collect();
    let default_effort = runtime["default_effort"]
        .as_str()
        .filter(|effort| efforts.iter().any(|known| known == effort))
        .map(str::to_owned);
    // The app's list has no description of a model, but may have a notice about it.
    let note = [&listed["description"], &listed["notice"]["text"]]
        .into_iter()
        .map(|text| words(text, 160))
        .find(|text| !text.is_empty());
    let name = words(&listed["name"], 60);
    Some(Row {
        model: Model {
            id: id.to_owned(),
            name: if name.is_empty() { id.to_owned() } else { name },
            note,
            efforts,
            default_effort,
            older: listed["section"]
                .as_str()
                .is_some_and(|section| section != "main"),
            ..Model::default()
        },
        needs: listed["min_claude_code_version"]
            .as_str()
            .filter(|text| version(text).is_some())
            .map(str::to_owned),
    })
}

/// Text another program wrote, on one line and cut.
pub(super) fn words(value: &Value, most: usize) -> String {
    let text = value.as_str().unwrap_or_default();
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(most)
        .collect()
}

/// The models the server says this computer's Claude Code is too old for, with the version each
/// needs: Claude Code keeps them in `.claude.json` as options that cannot be chosen ("Opus 5.6
/// (disabled)", "Update to 2.1.354+ to use Opus 5.6").
pub(crate) fn updates(config: &Value) -> Vec<(String, String)> {
    config["additionalModelOptionsCache"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|option| option["disabled"] == true)
        .filter_map(|option| {
            let label = words(&option["label"], 60);
            let name = label.strip_suffix("(disabled)").unwrap_or(&label).trim();
            let needs = option["description"]
                .as_str()?
                .split(|c: char| !c.is_ascii_digit() && c != '.')
                .find(|part| version(part).is_some_and(|parts| parts.len() >= 3))?;
            (!name.is_empty()).then(|| (name.to_owned(), needs.to_owned()))
        })
        .collect()
}

impl Catalog {
    /// The list as the page shows it. `updates` are [`updates`] of every account's config;
    /// `installed` is asked for only when a model needs some version.
    pub(crate) fn models(
        self,
        updates: &[(String, String)],
        installed: impl FnOnce() -> Option<String>,
    ) -> Vec<Model> {
        let mut rows = self.rows;
        for row in &mut rows {
            for (name, needs) in updates {
                if *name == row.model.name && later(needs, row.needs.as_deref()) {
                    row.needs = Some(needs.clone());
                }
            }
        }
        let here = rows
            .iter()
            .any(|row| row.needs.is_some())
            .then(installed)
            .flatten()
            .and_then(|text| version(text.split_whitespace().next()?));
        rows.into_iter()
            .map(|row| Model {
                // With no version to compare with, nothing is held back.
                needs_version: row.needs.filter(|needs| {
                    here.as_ref()
                        .is_some_and(|here| version(needs).is_some_and(|needs| needs > *here))
                }),
                ..row.model
            })
            .collect()
    }
}

/// Whether version `a` is after `b`; any is after none.
fn later(a: &str, b: Option<&str>) -> bool {
    version(a) > b.and_then(version)
}

/// "2.1.354" as numbers.
pub(super) fn version(text: &str) -> Option<Vec<u32>> {
    let parts: Vec<u32> = text
        .split('.')
        .map(|part| part.parse().ok())
        .collect::<Option<_>>()?;
    (2..=4).contains(&parts.len()).then_some(parts)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn listed(id: &str, name: &str, section: &str) -> Value {
        json!({
            "id": id, "name": name, "section": section,
            "runtime": { "effort_levels": ["low", "medium", "high"], "default_effort": "medium" },
        })
    }

    fn file(fetched_at: i64, models: Vec<Value>) -> Value {
        json!({
            "version": 2, "fetchedAt": fetched_at,
            "catalog": { "surface": "ccd", "config": { "id": "x", "models": models } },
        })
    }

    fn names(models: &[Model]) -> Vec<&str> {
        models.iter().map(|m| m.name.as_str()).collect()
    }

    #[test]
    fn a_list_keeps_the_vendors_order_and_words() {
        let mut haiku = listed("claude-haiku-4-5-20251001", "Haiku 4.5", "overflow");
        haiku["runtime"] = json!({});
        let mut fable = listed("claude-fable-5-2", "Fable 5.2", "main");
        fable["notice"] = json!({ "text": "Draws down  usage\nmuch faster" });
        let mut off = listed("claude-sonnet-4-6", "Sonnet 4.6", "deprecated");
        off["disabled"] = json!(true);
        let mut secret = listed("claude-new-1", "New 1", "overflow");
        secret["confidential"] = json!(true);
        let models = parse(&file(
            1,
            vec![
                listed("claude-opus-5-6", "Opus 5.6", "main"),
                fable,
                listed("claude-opus-5-5", "Opus 5.5", "overflow"),
                haiku,
                off,
                secret,
                json!({ "id": "--flag", "name": "Bad" }),
            ],
        ))
        .unwrap()
        .models(&[], || panic!("nothing needs a version"));
        assert_eq!(
            names(&models),
            ["Opus 5.6", "Fable 5.2", "Opus 5.5", "Haiku 4.5"]
        );
        assert_eq!(
            models.iter().map(|m| m.older).collect::<Vec<_>>(),
            [false, false, true, true]
        );
        assert_eq!(models[0].efforts, ["low", "medium", "high"]);
        assert_eq!(models[0].default_effort.as_deref(), Some("medium"));
        assert!(models[3].efforts.is_empty());
        assert_eq!(
            models[1].note.as_deref(),
            Some("Draws down usage much faster")
        );
        assert!(models.iter().all(|m| m.needs_version.is_none()));
    }

    #[test]
    fn a_model_this_claude_code_is_too_old_for_says_which_version_it_needs() {
        let config = json!({ "additionalModelOptionsCache": [
            { "value": "cc-update-required-1", "label": "Opus 5.6 (disabled)",
              "description": "Update to 2.1.354+ to use Opus 5.6", "disabled": true },
            { "value": "claude-fable-5-2[1m]", "label": "Fable", "description": "Fable 5.2" },
        ] });
        let asked = updates(&config);
        assert_eq!(asked, [("Opus 5.6".to_owned(), "2.1.354".to_owned())]);

        let list = || {
            let mut old = listed("claude-opus-5-5", "Opus 5.5", "overflow");
            old["min_claude_code_version"] = json!("2.1.280");
            parse(&file(
                1,
                vec![listed("claude-opus-5-6", "Opus 5.6", "main"), old],
            ))
            .unwrap()
        };
        let needs = |installed: Option<&str>| -> Vec<Option<String>> {
            list()
                .models(&asked, || installed.map(str::to_owned))
                .into_iter()
                .map(|m| m.needs_version)
                .collect()
        };
        assert_eq!(
            needs(Some("2.1.353 (Claude Code)")),
            [Some("2.1.354".to_owned()), None]
        );
        // As numbers, not as text: 2.1.1000 is after 2.1.354.
        assert_eq!(needs(Some("2.1.1000 (Claude Code)")), [None, None]);
        assert_eq!(needs(Some("2.1.354")), [None, None]);
        assert_eq!(
            needs(Some("2.1.99 (Claude Code)")),
            [Some("2.1.354".to_owned()), Some("2.1.280".to_owned())]
        );
        // A version that cannot be read holds nothing back.
        assert_eq!(needs(Some("dev build")), [None, None]);
        assert_eq!(needs(None), [None, None]);
    }

    #[test]
    fn the_newest_list_of_the_organization_is_taken() {
        let home = tempfile::tempdir().unwrap();
        let (profile, shared) = (home.path().join("profile"), home.path().join("shared"));
        let write = |config: &Path, name: &str, fetched_at: i64, model: &str| {
            let folder = config.join(FOLDER);
            fs::create_dir_all(&folder).unwrap();
            let list = file(fetched_at, vec![listed("claude-opus-5-5", model, "main")]);
            fs::write(folder.join(name), list.to_string()).unwrap();
        };
        write(&profile, "org-1-aaaa-cc.json", 10, "of the profile");
        write(&shared, "org-1-aaaa-ccd.json", 30, "of the app");
        write(&shared, "org-1-aaaa-cc.badges.json", 90, "badges");
        write(&shared, "org-10-bbbb-ccd.json", 80, "of another");
        fs::write(shared.join(FOLDER).join("org-1-broken-cc.json"), "{").unwrap();
        let taken = |configs: &[(&Path, Option<&str>)]| {
            newest(configs.iter().copied()).map(|c| c.rows[0].model.name.clone())
        };
        let both = [(profile.as_path(), None), (shared.as_path(), Some("org-1"))];
        assert_eq!(taken(&both).as_deref(), Some("of the app"));
        assert_eq!(taken(&both[..1]).as_deref(), Some("of the profile"));
        assert_eq!(taken(&[(&shared, None)]).as_deref(), Some("of another"));
        assert_eq!(taken(&[(&shared, Some("org-3"))]), None);
        assert_eq!(taken(&[(&home.path().join("none"), None)]), None);
    }
}
