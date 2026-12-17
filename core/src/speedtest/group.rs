use super::{Controller, ExitTestKind, PanelExitTest};
use crate::{Profile, profile_revision};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Deserialize)]
pub struct GroupTest {
    target: String,
    kind: ExitTestKind,
    revision: String,
    url: Option<String>,
}

impl Controller {
    pub fn group_test(
        &self,
        request: GroupTest,
        mut progress: impl FnMut(usize, usize) -> Result<()>,
    ) -> Result<Value> {
        let text = self.profile_text()?;
        ensure!(
            profile_revision(&text) == request.revision,
            "配置已改变，请重新选择测速出口"
        );
        let profile: Profile = serde_json::from_str(&text)?;
        let profile = profile.with_services()?;
        let mut queue = Vec::new();
        let mut visited = HashSet::new();
        fn expand(
            p: &Profile,
            tag: &str,
            url: Option<String>,
            kind: ExitTestKind,
            seen: &mut HashSet<String>,
            queue: &mut Vec<(String, Option<String>)>,
        ) -> Result<()> {
            if !seen.insert(tag.to_string()) {
                return Ok(());
            }
            if let Some(group) = p.groups.iter().find(|g| g.tag == tag) {
                let target = url.or_else(|| match kind {
                    ExitTestKind::Latency => group.url_test.as_ref().map(|t| t.url.clone()),
                    _ => None,
                });
                for member in &group.outbounds {
                    expand(p, member, target.clone(), kind, seen, queue)?;
                }
            } else {
                ensure!(
                    tag == "direct" || p.nodes.iter().any(|n| n.tag == tag),
                    "测速出口已改变"
                );
                queue.push((tag.to_owned(), url));
            }
            Ok(())
        }
        let target_url =
            request.url.or_else(|| match request.kind {
                ExitTestKind::Latency => profile
                    .groups
                    .iter()
                    .find(|g| g.tag == request.target)
                    .map(|g| {
                        g.url_test
                            .as_ref()
                            .map_or("https://www.apple.com/robots.txt", |t| &t.url)
                            .to_string()
                    }),
                ExitTestKind::Bandwidth => None,
            });
        expand(
            &profile,
            &request.target,
            target_url,
            request.kind,
            &mut visited,
            &mut queue,
        )?;
        let total = queue.len();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let mut rows = vec![Value::Null; total];
        progress(0, total)?;
        std::thread::scope(|scope| -> Result<()> {
            let (send, receive) = std::sync::mpsc::channel();
            let mut workers = Vec::new();
            for _ in 0..total.min(4) {
                let send = send.clone();
                let (jobs, cursor, revision, kind) =
                    (&queue, &next, &request.revision, request.kind);
                workers.push(scope.spawn(move || {
                    loop {
                        let index = cursor.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some((tag, url)) = jobs.get(index) else {
                            break;
                        };
                        let measurement = self.panel_exit_test(PanelExitTest {
                            kind,
                            tag: tag.clone(),
                            url: url.clone(),
                            revision: revision.clone(),
                        });
                        let row = match measurement {
                            Ok(Some(v)) => v,
                            Ok(None) => break,
                            Err(e) => json!({"node":tag,"error":format!("{e:#}")}),
                        };
                        if send.send((index, row)).is_err() {
                            break;
                        }
                    }
                }));
            }
            drop(send);
            for (completed, (index, row)) in receive.into_iter().enumerate() {
                rows[index] = row;
                progress(completed + 1, total)?;
            }
            for worker in workers {
                worker.join().ok().context("测速工作线程异常退出")?;
            }
            Ok(())
        })?;
        if profile_revision(&self.profile_text()?) != request.revision
            || rows.contains(&Value::Null)
        {
            return Ok(Value::Null);
        }
        Ok(json!({"revision":request.revision,"results":rows}))
    }
}
