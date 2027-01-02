use super::{AppPage, Workspace};
use crate::{LiveConfig, style};
use gpui_kit::component::{button::ButtonVariants, theme::ActiveTheme};
use gpui_kit::{Context, Div, Task, div, prelude::*};
use insights_i18n::{t, tf};
use insights_ingest::live::discovery::{java_processes, recording_jvms, tracy_endpoints};
use std::net::SocketAddr;
use std::time::Duration;

struct JavaTarget {
    pid: u32,
    name: String,
    recording: bool,
    tracy: Option<SocketAddr>,
}

impl JavaTarget {
    fn capture(&self) -> LiveConfig {
        LiveConfig {
            jfr_pid: Some(self.pid),
            tracy: self.tracy.map(|addr| (addr.ip().to_string(), addr.port())),
            ..Default::default()
        }
    }
}

#[derive(Default)]
pub(super) struct Discovery {
    scanning: bool,
    targets: Vec<JavaTarget>,
    errors: Vec<String>,
    next_scan: Option<Task<()>>,
}

impl Workspace {
    pub(super) fn leave_discovery(&mut self) {
        self.discovery.next_scan = None;
        self.discovery.targets.clear();
        self.discovery.errors.clear();
    }

    pub(super) fn scan_targets(&mut self, cx: &mut Context<Self>) {
        if self.discovery.scanning {
            return;
        }
        self.discovery.scanning = true;
        let java = cx.background_executor().spawn(async {
            let processes = java_processes()?;
            let recording = if processes.is_empty() {
                Ok(Default::default())
            } else {
                recording_jvms()
            };
            Ok::<_, anyhow::Error>((processes, recording))
        });
        let tracy = cx.background_executor().spawn(async { tracy_endpoints() });
        cx.spawn(async move |this, cx| {
            let (java, tracy) = (java.await, tracy.await);
            let _ = this.update(cx, |ws, cx| {
                let scan = &mut ws.discovery;
                scan.scanning = false;
                if ws.page != AppPage::Home {
                    return;
                }
                scan.errors.clear();
                let tracy = tracy.unwrap_or_else(|err| {
                    scan.errors.push(format!("Tracy · {err:#}"));
                    Default::default()
                });
                scan.targets.clear();
                match java {
                    Ok((processes, recording)) => {
                        let recording = recording.unwrap_or_else(|err| {
                            scan.errors.push(format!("JFR · {err:#}"));
                            Default::default()
                        });
                        scan.targets
                            .extend(processes.into_iter().map(|(pid, name)| JavaTarget {
                                pid,
                                name,
                                recording: recording.contains(&pid),
                                tracy: tracy.get(&pid).copied(),
                            }));
                    }
                    Err(err) => scan.errors.push(format!("JDK jps · {err:#}")),
                }
                scan.next_scan = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_secs(3)).await;
                    let _ = this.update(cx, |ws, cx| ws.scan_targets(cx));
                }));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn discovery_panel(&self, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let scan = &self.discovery;
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap_2()
            .p_2()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(style::panel_label(theme, t!("ui.live.targets")))
                    .when(scan.scanning, |row| {
                        row.child(style::badge(theme, t!("ui.live.scanning"), theme.primary))
                    }),
            )
            .when(scan.targets.is_empty() && scan.errors.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(style::TEXT)
                        .text_color(theme.muted_foreground)
                        .child(if scan.next_scan.is_none() {
                            t!("ui.live.scanning")
                        } else {
                            t!("ui.live.no_targets")
                        }),
                )
            })
            .children(scan.errors.iter().map(|err| {
                div()
                    .text_size(style::TEXT)
                    .text_color(theme.danger)
                    .child(tf!("ui.live.scan_error", err = err))
            }))
            .children(scan.targets.iter().map(|target| {
                let label = format!("PID {}  {}", target.pid, target.name);
                let config = target.capture();
                let name = if target.name.is_empty() {
                    format!("PID {}", target.pid)
                } else {
                    target.name.clone()
                };
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_2()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .hover(|row| row.border_color(theme.primary.opacity(0.35)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_size(style::TEXT)
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(name),
                            )
                            .child(
                                div()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_size(style::DETAIL)
                                    .text_color(theme.muted_foreground)
                                    .child(format!("PID {}", target.pid)),
                            ),
                    )
                    .when(target.recording, |row| {
                        row.child(style::badge(theme, "JFR", theme.primary))
                    })
                    .when_some(target.tracy, |row, addr| {
                        row.child(style::badge(
                            theme,
                            format!("Tracy · {}", addr.port()),
                            theme.primary,
                        ))
                    })
                    .child(
                        style::button(("capture-java", target.pid as usize))
                            .primary()
                            .label(t!("ui.live.attach"))
                            .accessibility_label(tf!("ui.live.attach_target", target = label))
                            .on_click(cx.listener(move |ws, _, _, cx| {
                                if ws.has_loaded_session
                                    || ws.active_load().is_some()
                                    || !ws.pending_tp_retries.is_empty()
                                {
                                    crate::open_workspace_window(
                                        None,
                                        None,
                                        Vec::new(),
                                        Some(config.clone()),
                                        ws.prefs.clone(),
                                        cx,
                                    );
                                } else {
                                    ws.start_live(config.clone(), cx);
                                }
                            })),
                    )
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_combines_available_sources_regardless_of_recording_tag() {
        let addr: SocketAddr = "127.0.0.1:9010".parse().unwrap();
        for recording in [false, true] {
            for tracy in [None, Some(addr)] {
                let target = JavaTarget {
                    pid: 42,
                    name: "demo".into(),
                    recording,
                    tracy,
                };
                let config = target.capture();
                assert_eq!(config.jfr_pid, Some(42));
                assert_eq!(config.tracy, tracy.map(|_| ("127.0.0.1".into(), 9010)));
            }
        }
    }
}
