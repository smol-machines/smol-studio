//! One Docker snapshot backs both Compose groups and standalone containers.
use crate::compose::Project;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub struct Inventory {
    pub rows: Vec<Value>,
    pub projects: Vec<Project>,
}
impl Inventory {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        // Also validates container identities and rejects duplicates before publishing either view.
        let projects = crate::compose::parse(bytes)?;
        let rows = bytes
            .split(|b| *b == b'\n')
            .filter(|l| !l.is_empty())
            .map(|line| {
                let c: crate::compose::Container = serde_json::from_slice(line)
                    .map_err(|_| "Docker returned an invalid container inventory.")?;
                Ok(json!({"ID": c.id, "Names": c.name, "Image": c.image, "State": c.state}))
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Self { rows, projects })
    }
}

#[derive(Debug, PartialEq)]
pub enum Entry {
    Project(usize),
    Container { index: usize, grouped: bool },
}

pub fn entries(
    rows: &[Value],
    projects: &[Project],
    collapsed: &HashSet<String>,
    query: &str,
) -> Vec<Entry> {
    let query = query.trim().to_lowercase();
    let matches = |row: &Value| {
        ["Names", "Image", "ID"].iter().any(|key| {
            row[key]
                .as_str()
                .unwrap_or("")
                .to_lowercase()
                .contains(&query)
        })
    };
    let by_id: HashMap<_, _> = rows
        .iter()
        .enumerate()
        .filter_map(|(index, row)| row["ID"].as_str().map(|id| (id, index)))
        .collect();
    let mut grouped = HashSet::new();
    let mut result = Vec::new();
    for (index, project) in projects.iter().enumerate() {
        let project_matches = project.name.to_lowercase().contains(&query);
        let mut children = Vec::new();
        for container in &project.containers {
            if let Some(&row) = by_id.get(container.id.as_str()) {
                grouped.insert(row);
                if project_matches
                    || matches(&rows[row])
                    || container.service.to_lowercase().contains(&query)
                {
                    children.push(row);
                }
            }
        }
        if project_matches || !children.is_empty() {
            result.push(Entry::Project(index));
            // Searching reveals matching children without changing saved expansion state.
            if !collapsed.contains(&project.name) || !query.is_empty() {
                result.extend(children.into_iter().map(|index| Entry::Container {
                    index,
                    grouped: true,
                }));
            }
        }
    }
    let mut standalone: Vec<_> = rows
        .iter()
        .enumerate()
        .filter(|(index, row)| !grouped.contains(index) && matches(row))
        .collect();
    standalone.sort_by_key(|(_, row)| row["Names"].as_str().unwrap_or(""));
    result.extend(standalone.into_iter().map(|(index, _)| Entry::Container {
        index,
        grouped: false,
    }));
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Inventory {
        let row = |id, project, service, name| {
            json!({"id":id,"name":name,"image":"alpine","state":"running","project":project,"service":service,"one_off":"False"}).to_string()
        };
        Inventory::parse(
            [
                row("aa", "shop", "web", "shop-web-1"),
                row("bb", "shop", "web", "shop-web-2"),
                row("cc", "", "", "worker"),
                row("dd", "incomplete", "", "partial-label"),
            ]
            .join("\n")
            .as_bytes(),
        )
        .unwrap()
    }
    #[test]
    fn groups_replicas_once_and_retains_standalone_and_partial_labels() {
        let inventory = fixture();
        let actual = entries(&inventory.rows, &inventory.projects, &HashSet::new(), "");
        assert_eq!(
            actual,
            vec![
                Entry::Project(0),
                Entry::Container {
                    index: 0,
                    grouped: true
                },
                Entry::Container {
                    index: 1,
                    grouped: true
                },
                Entry::Container {
                    index: 3,
                    grouped: false
                },
                Entry::Container {
                    index: 2,
                    grouped: false
                }
            ]
        );
    }
    #[test]
    fn search_reveals_children_of_collapsed_groups_without_duplicating_them() {
        let inventory = fixture();
        let collapsed = HashSet::from(["shop".into()]);
        assert_eq!(
            entries(&inventory.rows, &inventory.projects, &collapsed, "web-2"),
            vec![
                Entry::Project(0),
                Entry::Container {
                    index: 1,
                    grouped: true
                }
            ]
        );
        assert_eq!(
            entries(&inventory.rows, &inventory.projects, &collapsed, "SHOP").len(),
            3
        );
        assert_eq!(
            entries(&inventory.rows, &inventory.projects, &collapsed, "").len(),
            3
        );
        assert!(entries(&inventory.rows, &inventory.projects, &collapsed, "missing").is_empty());
    }
    #[test]
    fn saved_project_survives_removal_of_its_containers() {
        let mut inventory = Inventory::parse(b"").unwrap();
        inventory.projects.push(Project {
            name: "saved-app".into(),
            containers: vec![],
            source: None,
        });
        assert_eq!(
            entries(
                &inventory.rows,
                &inventory.projects,
                &HashSet::new(),
                "saved"
            ),
            vec![Entry::Project(0)]
        );
    }
    #[test]
    fn rejects_duplicate_or_malformed_inventory_instead_of_publishing_partial_groups() {
        let line = json!({"id":"aa","name":"web","image":"alpine","state":"exited","project":"shop","service":"web","one_off":"True"}).to_string();
        assert!(Inventory::parse(format!("{line}\n{line}").as_bytes()).is_err());
        assert!(Inventory::parse(format!("{line}\n{{}}").as_bytes()).is_err());
    }
}
