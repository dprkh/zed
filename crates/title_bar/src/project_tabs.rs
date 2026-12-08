use std::collections::HashMap;

use gpui::{
    Context, Entity, FocusHandle, KeyDownEvent, PathPromptOptions, Render, ScrollHandle,
    Subscription, WeakEntity, Window,
};
use project::DirectoryLister;
use ui::{Tab, TabBar, TabPosition, Tooltip, prelude::*};
use util::ResultExt;
use workspace::{
    MultiWorkspace, OpenMode, OpenPathPromptMode, ProjectGroupKey, notifications::NotifyTaskExt,
};

#[derive(Clone)]
struct DraggedProjectTab {
    multi_workspace: WeakEntity<MultiWorkspace>,
    key: ProjectGroupKey,
    label: SharedString,
}

impl Render for DraggedProjectTab {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .px_2()
            .h(Tab::container_height(cx))
            .bg(cx.theme().colors().tab_active_background)
            .child(Label::new(self.label.clone()).size(LabelSize::Small))
    }
}

pub(super) struct ProjectTabs {
    multi_workspace: WeakEntity<MultiWorkspace>,
    focus_handle: FocusHandle,
    scroll_handle: ScrollHandle,
    visible_selection: Option<(ProjectGroupKey, usize)>,
    last_width: Pixels,
    _subscription: Subscription,
}

impl ProjectTabs {
    pub fn new(multi_workspace: Entity<MultiWorkspace>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: multi_workspace.read(cx).project_tabs_focus_handle().clone(),
            multi_workspace: multi_workspace.downgrade(),
            scroll_handle: ScrollHandle::new(),
            visible_selection: None,
            last_width: px(0.),
            _subscription: cx.observe(&multi_workspace, |_, _, cx| cx.notify()),
        }
    }

    fn open_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(multi_workspace) = self.multi_workspace.upgrade() else {
            return;
        };
        let workspace = multi_workspace.read(cx).workspace().clone();
        let paths = workspace.update(cx, |workspace, cx| {
            workspace.prompt_for_open_path(
                PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: true,
                    prompt: None,
                },
                DirectoryLister::Local(
                    workspace.project().clone(),
                    workspace.app_state().fs.clone(),
                ),
                OpenPathPromptMode::SelectPath,
                window,
                cx,
            )
        });
        cx.spawn_in(window, async move |_, cx| {
            let Some(selection) = paths.await? else {
                return anyhow::Ok(());
            };
            multi_workspace
                .update_in(cx, |multi_workspace, window, cx| {
                    multi_workspace.open_project(selection.paths, OpenMode::Activate, window, cx)
                })?
                .await?;
            Ok(())
        })
        .detach_and_notify_err(workspace.downgrade(), window, cx);
    }

    fn close_project(
        &mut self,
        key: &ProjectGroupKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(multi_workspace) = self.multi_workspace.upgrade() else {
            return;
        };
        let workspace = multi_workspace.read(cx).workspace().downgrade();
        multi_workspace
            .update(cx, |multi_workspace, cx| {
                multi_workspace.remove_project_group(key, window, cx)
            })
            .detach_and_notify_err(workspace, window, cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let forward = match event.keystroke.key.as_str() {
            "right" => true,
            "left" => false,
            _ => return,
        };
        self.multi_workspace
            .update(cx, |multi_workspace, cx| {
                multi_workspace.cycle_project(forward, window, cx);
            })
            .log_err();
        self.focus_handle.focus(window, cx);
        cx.stop_propagation();
    }
}

impl Render for ProjectTabs {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(multi_workspace) = self.multi_workspace.upgrade() else {
            return div().into_any_element();
        };
        let groups = multi_workspace.read(cx).open_project_groups(cx);
        let active_workspace = multi_workspace.read(cx).workspace();
        let active_index = groups
            .iter()
            .position(|group| group.workspaces.contains(active_workspace))
            .unwrap_or_default();
        if let Some(group) = groups.get(active_index) {
            let selection = (group.key.clone(), active_index);
            if self.visible_selection.as_ref() != Some(&selection) {
                self.scroll_handle.scroll_to_item(active_index);
                self.visible_selection = Some(selection);
            }
        }

        let mut paths: Vec<_> = groups
            .iter()
            .flat_map(|group| group.key.path_list().paths().iter().cloned())
            .collect();
        paths.sort_unstable();
        paths.dedup();
        let details = util::disambiguate::compute_disambiguation_details(&paths, |path, detail| {
            project::path_suffix(path, detail)
        });
        let path_details: HashMap<_, _> = paths.into_iter().zip(details).collect();
        let group_keys: Vec<_> = groups.iter().map(|group| group.key.clone()).collect();
        let tabs = groups
            .iter()
            .enumerate()
            .map(|(index, group)| {
                let key = group.key.clone();
                let label = group.key.display_name(&path_details);
                let host = group.key.host();
                let label: SharedString = if let Some(host) = host.as_ref() {
                    format!("{label} ({})", host.display_name()).into()
                } else {
                    label
                };
                let tooltip = group
                    .key
                    .path_list()
                    .ordered_paths()
                    .map(|path| path.to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("\n");
                let position = if index == 0 {
                    TabPosition::First
                } else if index + 1 == groups.len() {
                    TabPosition::Last
                } else {
                    TabPosition::Middle(index.cmp(&active_index))
                };
                let tab = Tab::new(("project-tab", index))
                    .debug_selector(move || format!("PROJECT-TAB-{index}"))
                    .position(position)
                    .toggle_state(index == active_index)
                    .role(gpui::Role::Tab)
                    .aria_label(label.clone())
                    .aria_selected(index == active_index)
                    .when(index == active_index, |tab| tab.aria_active_descendant())
                    .tooltip(Tooltip::text(tooltip))
                    .on_click(cx.listener({
                        let key = key.clone();
                        move |this, _, window, cx| {
                            this.multi_workspace
                                .update(cx, |multi_workspace, cx| {
                                    multi_workspace.activate_project_group(&key, window, cx);
                                })
                                .log_err();
                        }
                    }))
                    .on_drag(
                        DraggedProjectTab {
                            multi_workspace: self.multi_workspace.clone(),
                            key: key.clone(),
                            label: label.clone(),
                        },
                        |tab, _, _, cx| cx.new(|_| tab.clone()),
                    )
                    .can_drop({
                        let multi_workspace = self.multi_workspace.clone();
                        move |dragged, _, _| {
                            dragged
                                .downcast_ref::<DraggedProjectTab>()
                                .is_some_and(|tab| tab.multi_workspace == multi_workspace)
                        }
                    })
                    .drag_over::<DraggedProjectTab>({
                        let group_keys = group_keys.clone();
                        move |style, tab, _, cx| {
                            let source_index = group_keys.iter().position(|key| *key == tab.key);
                            let style = style.border_color(cx.theme().colors().drop_target_border);
                            match source_index {
                                Some(source) if source > index => style.border_l_2(),
                                Some(source) if source < index => style.border_r_2(),
                                _ => style,
                            }
                        }
                    })
                    .on_drop(cx.listener({
                        let key = key.clone();
                        move |this, dragged: &DraggedProjectTab, _, cx| {
                            this.multi_workspace
                                .update(cx, |multi_workspace, cx| {
                                    multi_workspace.reorder_project_group(&dragged.key, &key, cx);
                                })
                                .log_err();
                        }
                    }))
                    .end_slot(
                        IconButton::new("close-project", IconName::Close)
                            .icon_size(IconSize::XSmall)
                            .aria_label("Close project")
                            .tooltip(Tooltip::text("Close Project"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_project(&key, window, cx);
                            })),
                    )
                    .child(
                        div()
                            .max_w(px(220.))
                            .overflow_hidden()
                            .child(Label::new(label).size(LabelSize::Small).truncate()),
                    );
                tab.render(window, cx).flex_none()
            })
            .collect::<Vec<_>>();

        let this = cx.weak_entity();
        div()
            .on_children_prepainted(move |_, _, cx| {
                this.update(cx, |this, cx| {
                    let width = this.scroll_handle.bounds().size.width;
                    if width != this.last_width {
                        this.last_width = width;
                        this.scroll_handle.scroll_to_item(active_index);
                        cx.notify();
                    }
                })
                .log_err();
            })
            .id("project-tabs")
            .key_context("ProjectTabs")
            .track_focus(&self.focus_handle)
            .tab_index(0isize)
            .role(gpui::Role::TabList)
            .aria_label("Projects")
            .w_full()
            .on_key_down(cx.listener(Self::on_key_down))
            .child(
                TabBar::new("project-tab-bar")
                    .track_scroll(&self.scroll_handle)
                    .children(tabs)
                    .end_child(
                        IconButton::new("open-project", IconName::Plus)
                            .aria_label("Open project")
                            .tooltip(Tooltip::text("Open Project"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_project(window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, MouseButton, TestAppContext};
    use project::Project;
    use workspace::AppState;

    #[gpui::test]
    async fn test_project_tabs_click_keyboard_drag_and_overflow(cx: &mut TestAppContext) {
        let app_state = cx.update(AppState::test);
        cx.update(|cx| theme_settings::init(theme::LoadThemes::JustBase, cx));
        let empty_project = Project::test(app_state.fs.clone(), [], cx).await;
        let mut projects = Vec::new();
        for index in 0..3 {
            let path =
                std::path::PathBuf::from(format!("/project-number-{index}-with-a-long-name"));
            app_state
                .fs
                .create_dir(&path)
                .await
                .expect("create project directory");
            projects.push(Project::test(app_state.fs.clone(), [path.as_path()], cx).await);
        }
        let (multi_workspace, cx) =
            cx.add_window_view(|window, cx| MultiWorkspace::test_new(empty_project, window, cx));
        let tabs = cx.new(|cx| ProjectTabs::new(multi_workspace.clone(), cx));
        multi_workspace.update_in(cx, |multi_workspace, window, cx| {
            multi_workspace.workspace().update(cx, |workspace, cx| {
                workspace.set_titlebar_item(tabs.clone().into(), window, cx);
            });
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("PROJECT-TAB-0").is_some());

        for project in projects {
            multi_workspace.update_in(cx, |multi_workspace, window, cx| {
                let workspace = multi_workspace.test_add_workspace(project, window, cx);
                workspace.update(cx, |workspace, cx| {
                    workspace.set_titlebar_item(tabs.clone().into(), window, cx);
                });
            });
        }
        cx.run_until_parked();
        let keys = multi_workspace.read_with(cx, |multi_workspace, _| {
            multi_workspace.project_group_keys()
        });
        let last_tab = cx.debug_bounds("PROJECT-TAB-2").expect("last project tab");
        cx.simulate_click(last_tab.center(), Modifiers::none());
        multi_workspace.read_with(cx, |multi_workspace, cx| {
            assert_eq!(
                multi_workspace.workspace().read(cx).project_group_key(cx),
                *keys.last().expect("last key")
            );
        });
        cx.update(|window, cx| {
            let focus_handle = multi_workspace.read(cx).project_tabs_focus_handle().clone();
            focus_handle.focus(window, cx);
        });
        cx.simulate_keystrokes("right");
        multi_workspace.read_with(cx, |multi_workspace, cx| {
            assert_eq!(
                multi_workspace.workspace().read(cx).project_group_key(cx),
                *keys.first().expect("first key")
            );
        });

        let first_tab = cx.debug_bounds("PROJECT-TAB-0").expect("first project tab");
        let last_tab = cx.debug_bounds("PROJECT-TAB-2").expect("last project tab");
        cx.simulate_mouse_down(first_tab.center(), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(last_tab.center(), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(last_tab.center(), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(last_tab.center(), MouseButton::Left, Modifiers::none());
        let reordered = multi_workspace.read_with(cx, |multi_workspace, _| {
            multi_workspace.project_group_keys()
        });
        let mut expected = keys.clone();
        let first = expected.remove(0);
        expected.push(first);
        assert_eq!(reordered, expected);
        multi_workspace.read_with(cx, |multi_workspace, cx| {
            assert_eq!(
                multi_workspace.workspace().read(cx).project_group_key(cx),
                *keys.first().expect("first key")
            );
        });

        cx.simulate_resize(gpui::size(px(120.), px(400.)));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        tabs.read_with(cx, |tabs, _| {
            assert!(
                tabs.scroll_handle.offset().x < px(0.),
                "offset: {:?}, bounds: {:?}, children: {}, selection: {:?}",
                tabs.scroll_handle.offset(),
                tabs.scroll_handle.bounds(),
                tabs.scroll_handle.children_count(),
                tabs.visible_selection,
            );
        });
    }
}
