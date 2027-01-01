//! 各类弹窗：管理 / 设置 / 添加 / 扫描文件夹 / 存档目录 / 启动参数确认 / 电源确认 / 手柄自检。

use crate::app::*;
use crate::backend;
use crate::images::ImageCache;
use crate::theme::{self, *};
use crate::update::UpdatePhase;
use eframe::egui::{self, Align, Align2, Color32, CornerRadius, Id, Layout, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui};
use chrono::Datelike;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;

fn btn(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).color(TEXT))
}

fn btn_primary(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).color(Color32::WHITE)).fill(ACCENT2).stroke(Stroke::new(1.0_f32, ACCENT2))
}

fn hint(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(12.0).color(MUTED)).wrap());
}

fn ach_pos_label(pos: &str) -> &'static str {
    match pos {
        "bottom-center" => "底部居中",
        "top-right" => "右上角",
        "top-left" => "左上角",
        _ => "右下角",
    }
}

fn ach_style_label(style: &str) -> &'static str {
    match style {
        "xbox" => "Xbox",
        "playstation" => "PlayStation",
        "steam" => "Steam",
        "nintendo" => "Nintendo Switch",
        "auto" => "自动（Steam 风格）",
        _ => "魔兽世界（默认）",
    }
}

fn section_title(ui: &mut Ui, text: &str) {
    ui.add_space(6.0);
    ui.separator();
    ui.label(RichText::new(text).size(12.5).color(MUTED));
}

fn modal_card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(egui::Margin::same(22))
}

fn title_row(ui: &mut Ui, title: &str, on_close: &mut bool) {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.add(egui::Button::new(RichText::new("✕").size(16.0).color(MUTED)).frame(false)).clicked() {
                *on_close = true;
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.label(RichText::new(title).font(bold_font(18.0)).color(TEXT));
            });
        });
    });
    ui.add_space(2.0);
}

fn tab_row(ui: &mut Ui, tabs: &[&str], active: &mut usize) {
    ui.horizontal(|ui| {
        for (i, name) in tabs.iter().enumerate() {
            let sel = *active == i;
            let b = egui::Button::new(RichText::new(*name).color(if sel { ACCENT } else { MUTED }).size(13.0))
                .frame(false)
                .fill(Color32::TRANSPARENT);
            let resp = ui.add(b);
            let r = resp.rect;
            if sel {
                ui.painter().line_segment(
                    [egui::pos2(r.left(), r.bottom() + 4.0), egui::pos2(r.right(), r.bottom() + 4.0)],
                    Stroke::new(2.0_f32, ACCENT),
                );
            }
            if resp.clicked() {
                *active = i;
                // 切分页后内容高度变化，多补几帧让居中弹窗按新尺寸重新布局
                ui.ctx().request_repaint();
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(40));
            }
        }
    });
    ui.add_space(6.0);
    ui.separator();
    ui.add_space(4.0);
}

fn preview_image(images: &mut ImageCache, ui: &mut Ui, url: &str, w: f32, h: f32, max_tex: (u32, u32), radius: u8) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, h), Sense::hover());
    let p = ui.painter().clone();
    p.rect_filled(rect, CornerRadius::same(radius), PANEL2);
    if !url.is_empty() {
        let ctx = ui.ctx().clone();
        if let Some((tid, sz)) = images.get(&ctx, url, max_tex.0, max_tex.1) {
            theme::paint_cover_round(&p, rect, tid, sz, Color32::WHITE, radius);
        }
    }
    p.rect_stroke(rect, CornerRadius::same(radius), Stroke::new(1.0_f32, BORDER), StrokeKind::Inside);
}

fn pick_image_file() -> Option<String> {
    rfd::FileDialog::new()
        .set_title("选择背景图")
        .add_filter("图片", &["png", "jpg", "jpeg", "webp", "bmp"])
        .pick_file()
        .map(|p| p.to_string_lossy().to_string())
}

fn pick_exe_file() -> Option<String> {
    rfd::FileDialog::new()
        .set_title("选择可执行文件 / 修改器")
        .add_filter("可执行文件", &["exe", "lnk", "bat"])
        .pick_file()
        .map(|p| p.to_string_lossy().to_string())
}

fn pick_folder() -> Option<String> {
    rfd::FileDialog::new().set_title("选择文件夹").pick_folder().map(|p| p.to_string_lossy().to_string())
}

impl App {
    pub fn paint_modals(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let screen = ctx.screen_rect();
        let modal_open = self.is_modal_open();
        if modal_open {
            ui.painter().rect_filled(screen, 0, Color32::from_rgba_unmultiplied(4, 6, 10, 178));
        }
        if self.gamepad_modal {
            self.paint_gamepad_modal(&ctx);
            return;
        }
        if self.manage.is_some() {
            self.paint_manage_modal(&ctx);
        } else if self.settings.is_some() {
            self.paint_settings_modal(&ctx);
        } else if self.add.is_some() {
            self.paint_add_modal(&ctx);
        } else if self.scan.is_some() {
            self.paint_scan_modal(&ctx);
        } else if self.save.is_some() {
            self.paint_save_modal(&ctx);
        }
        if self.launch_args.is_some() {
            self.paint_launch_args_modal(&ctx);
        }
        if self.power_confirm.is_some() {
            self.paint_power_confirm(&ctx);
        }
        if self.update.is_some() {
            self.paint_update_modal(&ctx);
        }
    }

    /* ============================= 自动更新弹窗 ============================= */

    fn paint_update_modal(&mut self, ctx: &egui::Context) {
        let Some(u) = self.update.as_ref() else { return };
        let info = u.info.clone();
        let phase = u.phase.clone();
        let error = u.error.clone();
        let progress = u.progress.load(Ordering::Relaxed);
        let screen = ctx.screen_rect();
        let card_w = 560.0f32.min(screen.width() - 80.0);
        let mut close = false;
        let mut action: Option<&'static str> = None;

        egui::Area::new(Id::new("update_modal"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                // 同一层内先画整屏遮罩（并拦截点击），再画卡片，保证卡片在最上层
                let _ = ui.interact(screen, Id::new("update_modal_backdrop"), Sense::click());
                ui.painter()
                    .rect_filled(screen, 0, Color32::from_rgba_unmultiplied(4, 6, 10, 178));
                modal_card_frame().show(ui, |ui| {
                    ui.set_width(card_w);
                    title_row(ui, &format!("发现新版本 v{}", info.version), &mut close);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("当前版本 v{}", crate::update::current_version()))
                                .size(13.0)
                                .color(MUTED),
                        );
                        ui.label(RichText::new("→").size(13.0).color(MUTED));
                        ui.label(
                            RichText::new(format!("最新正式版 v{}", info.version))
                                .font(bold_font(14.0))
                                .color(ACCENT),
                        );
                    });
                    ui.add_space(6.0);
                    if !info.notes.trim().is_empty() {
                        ui.label(RichText::new("更新说明").size(12.0).color(MUTED));
                        ScrollArea::vertical().max_height(150.0).auto_shrink([false, true]).show(ui, |ui| {
                            ui.add(
                                egui::Label::new(RichText::new(info.notes.trim()).size(12.5).color(TEXT)).wrap(),
                            );
                        });
                        ui.add_space(4.0);
                    }
                    match &phase {
                        UpdatePhase::Prompt => {
                            if info.asset_url.is_empty() {
                                hint(ui, "该版本没有提供可直接下载的程序，请点击下方「打开发布页」手动下载。");
                            } else {
                                let size = if info.asset_size > 0 {
                                    format!("（{:.1} MB）", info.asset_size as f64 / 1048576.0)
                                } else {
                                    String::new()
                                };
                                let name = if info.asset_name.is_empty() {
                                    "新版本程序"
                                } else {
                                    info.asset_name.as_str()
                                };
                                hint(
                                    ui,
                                    &format!(
                                        "点击「立即更新」将下载 {} {}，下载完成后自动重启并完成更新。",
                                        name, size
                                    ),
                                );
                            }
                            hint(ui, "不更新不影响当前版本正常使用；关闭提示后可随时打开发布页手动下载。");
                        }
                        UpdatePhase::Downloading => {
                            let total = info.asset_size;
                            let frac = if total > 0 {
                                (progress as f32 / total as f32).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            let text = if total > 0 {
                                format!(
                                    "正在下载… {:.1} / {:.1} MB",
                                    progress as f64 / 1048576.0,
                                    total as f64 / 1048576.0
                                )
                            } else {
                                format!("正在下载… {:.1} MB", progress as f64 / 1048576.0)
                            };
                            ui.add(egui::ProgressBar::new(frac).text(text));
                            hint(ui, "下载完成后会自动重启并完成更新；点击「取消下载」可中止。");
                        }
                        UpdatePhase::Ready { .. } => {
                            hint(ui, "下载完成，正在重启并完成更新…");
                        }
                        UpdatePhase::Failed => {
                            let msg = if error.is_empty() {
                                "更新失败".to_string()
                            } else {
                                format!("更新失败：{}", error)
                            };
                            ui.label(RichText::new(msg).size(13.0).color(DANGER));
                            hint(ui, "可以重试下载，或打开发布页手动下载；关闭提示不影响当前版本正常使用。");
                        }
                    }
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("发布页：{}", info.page_url))
                                .size(11.5)
                                .color(MUTED),
                        )
                        .truncate(),
                    );
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| match &phase {
                            UpdatePhase::Prompt => {
                                if ui.add(btn("稍后")).clicked() {
                                    close = true;
                                }
                                if ui.add(btn("打开发布页")).clicked() {
                                    action = Some("open_page");
                                }
                                if !info.asset_url.is_empty() && ui.add(btn_primary("立即更新")).clicked() {
                                    action = Some("download");
                                }
                            }
                            UpdatePhase::Downloading => {
                                if ui.add(btn("取消下载")).clicked() {
                                    close = true;
                                }
                            }
                            UpdatePhase::Ready { .. } => {
                                if ui.add(btn("稍后重启")).clicked() {
                                    close = true;
                                }
                                if ui.add(btn_primary("立即重启更新")).clicked() {
                                    action = Some("install");
                                }
                            }
                            UpdatePhase::Failed => {
                                if ui.add(btn("关闭")).clicked() {
                                    close = true;
                                }
                                if ui.add(btn("打开发布页")).clicked() {
                                    action = Some("open_page");
                                }
                                if !info.asset_url.is_empty() && ui.add(btn_primary("重试")).clicked() {
                                    action = Some("download");
                                }
                            }
                        });
                    });
                });
            });

        if let Some(a) = action {
            match a {
                "open_page" => self.open_update_page(),
                "download" => self.start_update_download(),
                "install" => {
                    let ready_path = match self.update.as_ref().map(|u| &u.phase) {
                        Some(UpdatePhase::Ready { path, .. }) => Some(path.clone()),
                        _ => None,
                    };
                    if let Some(p) = ready_path {
                        self.install_update_and_restart(&p);
                    }
                }
                _ => {}
            }
        }
        if close {
            self.dismiss_update();
        }
    }

    /* ============================= 管理弹窗 ============================= */

    fn paint_manage_modal(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.manage.take() else { return };
        let mut close = false;
        let mut act: Option<&'static str> = None;
        let card_w = 600.0f32.min(ctx.screen_rect().width() - 80.0);
        let body_max = (ctx.screen_rect().height() * 0.60).max(240.0);
        let audio_default = self.audio_default.clone();
        let audio_devices = self.audio_devices.clone();

        egui::Area::new(Id::new("manage_modal"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                modal_card_frame().show(ui, |ui| {
                    ui.set_width(card_w);
                    title_row(ui, &format!("管理 · {}", st.title.trim_start_matches("管理 · ")), &mut close);
                    tab_row(ui, &["资料", "图片", "启动", "存档"], &mut st.tab);
                    ScrollArea::vertical().max_height(body_max).auto_shrink([false, true]).show(ui, |ui| {
                        match st.tab {
                            0 => {
                                hint(ui, "Steam appid（用于补全资料：名称/封面/背景/徽标，并可按它拉取该游戏的全部 DLC 清单（非 Steam 游戏也适用，勾选自己已拥有的那几项）；不影响启动方式，非 Steam 游戏填了也还是按自己的启动路径走）");
                                ui.horizontal(|ui| {
                                    let bw = 104.0;
                                    let w = (ui.available_width() - bw - 8.0).max(100.0);
                                    ui.add_sized([w, 34.0], TextEdit::singleline(&mut st.appid).hint_text("如 730"));
                                    if ui.add_sized([bw, 34.0], btn("查询并补全")).clicked() {
                                        act = Some("query_meta");
                                    }
                                });
                                ui.add_space(8.0);
                                hint(ui, "显示名称（中文名；留空则优先用自动抓取的中文名，部分游戏 Steam 无中文标题需手填）");
                                ui.horizontal(|ui| {
                                    let bw = 60.0;
                                    let w = (ui.available_width() - bw - 8.0).max(100.0);
                                    ui.add_sized([w, 34.0], TextEdit::singleline(&mut st.custom_name).hint_text("如 反恐精英 2"));
                                    if ui.add_sized([bw, 34.0], btn("清除")).clicked() {
                                        st.custom_name.clear();
                                        act = Some("name_cleared");
                                    }
                                });
                            }
                            1 => {
                                ui.horizontal_top(|ui| {
                                    preview_image(&mut self.images, ui, &st.cover_url, 112.0, 150.0, (336, 450), 10);
                                    ui.add_space(4.0);
                                    ui.vertical(|ui| {
                                        ui.set_width((card_w - 112.0 - 24.0).max(160.0));
                                        hint(ui, "自定义封面图（卡片竖版图；战网/育碧等无 appid 的游戏拿不到在线封面，在这里指定）");
                                        ui.horizontal(|ui| {
                                            if ui.add(btn("本地封面")).clicked() {
                                                act = Some("pick_cover");
                                            }
                                            if ui.add(btn("清除")).clicked() {
                                                act = Some("clear_cover");
                                            }
                                        });
                                        ui.label(RichText::new(&st.cover_path_text).size(11.5).color(MUTED));
                                    });
                                });
                                ui.add_space(10.0);
                                let bw = ui.available_width();
                                preview_image(&mut self.images, ui, &st.bg_url, bw, 120.0, (960, 320), 12);
                                ui.add_space(6.0);
                                hint(ui, "自定义背景图（本地图片，或从 SteamGridDB 在线挑图）");
                                ui.horizontal(|ui| {
                                    if ui.add(btn("本地背景")).clicked() {
                                        act = Some("pick_bg");
                                    }
                                    if ui.add(btn("SteamGridDB 官网")).clicked() {
                                        act = Some("grid_bg");
                                    }
                                    if ui.add(btn("清除")).clicked() {
                                        act = Some("clear_bg");
                                    }
                                });
                                ui.label(RichText::new(&st.bg_path_text).size(11.5).color(MUTED));
                            }
                            2 => {
                                hint(ui, "启动音频输出通道（留空 = 跟随设置里的默认通道）");
                                ui.horizontal(|ui| {
                                    let combo_w = (ui.available_width() - 96.0 - 8.0).max(140.0);
                                    let sel_text = if st.audio_loading {
                                        "读取中…".to_string()
                                    } else if st.audio_device.is_empty() {
                                        "跟随设置里的默认通道".to_string()
                                    } else {
                                        let name = audio_devices
                                            .iter()
                                            .find(|(i, _)| i == &st.audio_device)
                                            .map(|(_, n)| n.clone())
                                            .unwrap_or_else(|| st.audio_device.clone());
                                        format!("{}（当前系统默认）", name)
                                    };
                                    egui::ComboBox::from_id_salt("manage_audio_sel")
                                        .width(combo_w)
                                        .selected_text(RichText::new(sel_text).size(13.0))
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(&mut st.audio_device, String::new(), "跟随设置里的默认通道");
                                            for (id, name) in &audio_devices {
                                                let label = if *id == audio_default {
                                                    format!("{}（当前系统默认）", name)
                                                } else {
                                                    name.clone()
                                                };
                                                ui.selectable_value(&mut st.audio_device, id.clone(), label);
                                            }
                                        });
                                    if ui.add(btn("试听切换")).clicked() {
                                        act = Some("test_audio");
                                    }
                                });
                                hint(ui, &st.audio_hint);
                                ui.add_space(8.0);
                                hint(ui, "修改器 / 启动器（随游戏联动）");
                                ui.horizontal(|ui| {
                                    if ui.add(btn("选择文件")).clicked() {
                                        act = Some("pick_trainer");
                                    }
                                    let path = st.trainer.clone().unwrap_or_else(|| "未设置".into());
                                    ui.label(RichText::new(path).size(12.0).color(MUTED));
                                });
                                hint(ui, "需要管理员权限的修改器（风灵月影等）会自动请求提权，届时请在 UAC 窗口点「是」。");
                                ui.add_space(8.0);
                                hint(ui, "启动顺序");
                                ui.horizontal(|ui| {
                                    ui.radio_value(&mut st.launch_order, "game-first".to_string(), "先游戏后修改器");
                                    ui.radio_value(&mut st.launch_order, "trainer-first".to_string(), "先修改器后游戏");
                                });
                                ui.add_space(6.0);
                                hint(ui, "修改器延迟启动（毫秒）");
                                ui.add_sized([140.0, 32.0], TextEdit::singleline(&mut st.trainer_delay));
                                ui.add_space(8.0);
                                hint(ui, "启动选项");
                                ui.horizontal(|ui| {
                                    let is_ask = st.launch_args_mode == "ask";
                                    egui::ComboBox::from_id_salt("manage_args_mode")
                                        .width(170.0)
                                        .selected_text(if is_ask { "在开始游戏时询问" } else { "使用下方参数" })
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(&mut st.launch_args_mode, "normal".into(), "使用下方参数");
                                            ui.selectable_value(&mut st.launch_args_mode, "ask".into(), "在开始游戏时询问");
                                        });
                                    if is_ask {
                                        hint(ui, "启动时会弹窗确认");
                                    }
                                });
                                hint(ui, "高级用户可以在这里输入对启动选项的修改（会随游戏一起传给可执行文件）。");
                                ui.add_sized([ui.available_width(), 32.0], TextEdit::singleline(&mut st.launch_args).hint_text("例如：-windowed -novid -dx11"));
                                ui.horizontal_wrapped(|ui| {
                                    for arg in ["-windowed", "-fullscreen", "-novid", "-dx11", "-dx12", "-skipintro"] {
                                        if ui.add(egui::Button::new(RichText::new(arg).size(11.5).color(MUTED)).fill(PANEL2).corner_radius(CornerRadius::same(12))).clicked() {
                                            let cur = st.launch_args.trim().to_string();
                                            if !cur.split_whitespace().any(|x| x == arg) {
                                                st.launch_args = if cur.is_empty() { arg.to_string() } else { format!("{} {}", cur, arg) };
                                            }
                                        }
                                    }
                                });
                                if st.is_steam {
                                    section_title(ui, "Steam 启动项同步");
                                    ui.checkbox(
                                        &mut st.sync_steam,
                                        RichText::new("保存时同时写入 Steam 自带的「启动选项」（localconfig.vdf）").size(13.0),
                                    );
                                    ui.horizontal(|ui| {
                                        if ui.add(btn("⇩ 读取 Steam 启动项")).clicked() {
                                            act = Some("pull_steam");
                                        }
                                        let cur_local = st.launch_args.trim().to_string();
                                        let hint_txt = if st.steam_args.is_empty() {
                                            "Steam 启动项：未设置".to_string()
                                        } else {
                                            let local_part = crate::steamlaunch::to_local_args(&st.steam_args);
                                            format!(
                                                "Steam 启动项：{}{}",
                                                st.steam_args,
                                                if cur_local == local_part.trim() { "（与上方一致）" } else { "" }
                                            )
                                        };
                                        ui.label(RichText::new(hint_txt).size(11.5).color(MUTED));
                                    });
                                    hint(ui, "Steam 客户端里「属性 → 启动选项」填的就是这一项；写回后 Steam 需重启才能读到新值。");
                                }
                            }
                            _ => {
                                hint(ui, "存档目录（留空则自动探测；也可手动指定，一键直达）");
                                ui.horizontal_wrapped(|ui| {
                                    if ui.add(btn("打开存档目录")).clicked() {
                                        act = Some("open_save");
                                    }
                                    if ui.add(btn("SteamDB 查询")).clicked() {
                                        act = Some("search_save");
                                    }
                                    if ui.add(btn("选择目录")).clicked() {
                                        act = Some("pick_save_dir");
                                    }
                                    if ui.add(btn("清除")).clicked() {
                                        act = Some("clear_save_dir");
                                    }
                                });
                                let path = st.save_dir.clone().unwrap_or_else(|| "自动探测".into());
                                ui.label(RichText::new(path).size(11.5).color(MUTED));
                            }
                        }
                    });
                    ui.add_space(6.0);
                    ui.separator();
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(btn_primary("保存")).clicked() {
                            act = Some("save");
                        }
                    });
                });
            });

        if close {
            return;
        }
        self.manage = Some(st);
        if let Some(a) = act {
            match a {
                "save" => self.manage_save(),
                "query_meta" => self.manage_query_meta(),
                "name_cleared" => self.status("已清除手填名称，保存后生效"),
                "pick_cover" => self.manage_pick_cover(),
                "clear_cover" => self.manage_clear("customCover", "已清除自定义封面"),
                "pick_bg" => self.manage_pick_bg(),
                "clear_bg" => self.manage_clear("customBackground", "已清除自定义背景"),
                "grid_bg" => self.manage_open_grid_bg(),
                "test_audio" => self.manage_test_audio(),
                "pick_trainer" => {
                    if let Some(p) = pick_exe_file() {
                        if let Some(m) = &mut self.manage {
                            m.trainer = Some(p);
                        }
                    }
                }
                "pull_steam" => {
                    let steam_args = self.manage.as_ref().map(|m| m.steam_args.clone()).unwrap_or_default();
                    if steam_args.is_empty() {
                        self.status("Steam 里没有为这款游戏设置启动选项");
                    } else if let Some(m) = &mut self.manage {
                        m.launch_args = crate::steamlaunch::to_local_args(&steam_args);
                        self.status("已读取 Steam 启动项，点「保存」后生效");
                    }
                }
                "open_save" => {
                    let id = self.manage.as_ref().map(|m| m.id.clone()).unwrap_or_default();
                    let r = self.backend.open_save_dir(&id, None);
                    let msg = backend::get_str(&r, "message");
                    self.status(if msg.is_empty() { "已打开存档目录".into() } else { msg.to_string() });
                }
                "search_save" => {
                    let id = self.manage.as_ref().map(|m| m.id.clone()).unwrap_or_default();
                    let r = self.backend.search_save_online(Some(&id), Some("steamdb"));
                    let term = backend::get_str(&r, "term").to_string();
                    if backend::get_bool(&r, "ok", false) {
                        self.status(format!("已在浏览器打开查询：「{}」", term));
                    } else {
                        self.status(backend::get_str(&r, "message").to_string());
                    }
                }
                "pick_save_dir" => {
                    if let Some(p) = pick_folder() {
                        let id = self.manage.as_ref().map(|m| m.id.clone()).unwrap_or_default();
                        self.backend.set_game_config(&id, json!({ "saveDir": p }));
                        if let Some(m) = &mut self.manage {
                            m.save_dir = Some(p);
                        }
                        self.status("已指定存档目录");
                    }
                }
                "clear_save_dir" => {
                    let id = self.manage.as_ref().map(|m| m.id.clone()).unwrap_or_default();
                    self.backend.set_game_config(&id, json!({ "saveDir": "" }));
                    if let Some(m) = &mut self.manage {
                        m.save_dir = None;
                    }
                    self.status("已恢复自动探测存档目录");
                }
                _ => {}
            }
        }
    }

    fn manage_save(&mut self) {
        let Some(st) = self.manage.take() else { return };
        let mut patch = json!({
            "launchOrder": st.launch_order,
            "trainerDelay": st.trainer_delay.trim().parse::<i64>().unwrap_or(0),
            "customName": st.custom_name.trim(),
            "launchArgs": st.launch_args.trim(),
            "launchArgsMode": if st.launch_args_mode == "ask" { "ask" } else { "normal" },
            "syncSteam": st.is_steam && st.sync_steam,
            "saveDir": st.save_dir.clone().unwrap_or_default(),
            "audioDevice": st.audio_device.clone(),
        });
        if let Some(t) = &st.trainer {
            patch["trainer"] = json!(t);
        }
        let r = self.backend.set_game_config(&st.id, patch);
        self.refresh_list();
        let msg = r
            .get("steamSync")
            .and_then(|s| s.get("message"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        self.status(msg.unwrap_or_else(|| "已保存".into()));
    }

    fn manage_query_meta(&mut self) {
        let Some(st) = &self.manage else { return };
        let appid = st.appid.trim().to_string();
        if appid.is_empty() || !appid.chars().all(|c| c.is_ascii_digit()) {
            self.status("appid 必须是数字");
            return;
        }
        self.status("正在查询并补全…");
        self.backend.metadata_async("manage", appid, true);
    }

    fn manage_sync_preview(&mut self) {
        let Some(id) = self.manage.as_ref().map(|m| m.id.clone()) else { return };
        let Some(g) = self.game_by_id(&id).cloned() else { return };
        if let Some(m) = &mut self.manage {
            m.cover_url = backend::get_str(&g, "cover").to_string();
            m.bg_url = backend::get_str(&g, "background").to_string();
            m.cover_path_text = {
                let p = backend::get_str(&g, "customCoverPath");
                if !p.is_empty() {
                    p.to_string()
                } else if backend::get_bool(&g, "hasCustomCover", false) {
                    "已设置".into()
                } else {
                    "未设置（使用在线/默认封面）".into()
                }
            };
            m.bg_path_text = {
                let p = backend::get_str(&g, "customBackgroundPath");
                if !p.is_empty() {
                    p.to_string()
                } else if backend::get_bool(&g, "hasCustomBg", false) {
                    "已设置".into()
                } else {
                    "未设置".into()
                }
            };
        }
    }

    fn manage_pick_cover(&mut self) {
        let Some(id) = self.manage.as_ref().map(|m| m.id.clone()) else { return };
        if let Some(p) = pick_image_file() {
            self.backend.set_game_config(&id, json!({ "customCover": p }));
            self.refresh_list();
            self.manage_sync_preview();
            self.status("已设置自定义封面");
        }
    }

    fn manage_pick_bg(&mut self) {
        let Some(id) = self.manage.as_ref().map(|m| m.id.clone()) else { return };
        if let Some(p) = pick_image_file() {
            self.backend.set_game_config(&id, json!({ "customBackground": p }));
            self.refresh_list();
            self.manage_sync_preview();
            self.status("已设置本地背景");
        }
    }

    fn manage_clear(&mut self, field: &str, msg: &str) {
        let Some(id) = self.manage.as_ref().map(|m| m.id.clone()) else { return };
        self.backend.set_game_config(&id, json!({ field: "" }));
        self.refresh_list();
        self.manage_sync_preview();
        self.status(msg);
    }

    fn manage_open_grid_bg(&mut self) {
        let Some(id) = self.manage.as_ref().map(|m| m.id.clone()) else { return };
        let Some(g) = self.game_by_id(&id).cloned() else { return };
        let mut term = backend::get_str(&g, "nameEn").trim().to_string();
        if term.is_empty() {
            term = backend::get_str(&g, "name").trim().to_string();
        }
        if term.is_empty() {
            self.status("该游戏没有可用名称，无法打开 SteamGridDB");
            return;
        }
        let url = format!(
            "https://www.steamgriddb.com/search/grids?term={}",
            crate::netfetch::url_encode_component(&term)
        );
        backend::open_external(&url);
        self.status(format!("已在浏览器打开 SteamGridDB：{}", term));
    }

    fn manage_test_audio(&mut self) {
        let id = self.manage.as_ref().map(|m| m.audio_device.clone()).unwrap_or_default();
        if id.is_empty() {
            self.status("请先选择一个音频通道（选「跟随设置里的默认通道」无需试听）");
            return;
        }
        self.status("正在切换音频通道…");
        let r = self.backend.audio_apply(&id);
        if !backend::get_bool(&r, "ok", false) {
            let msg = backend::get_str(&r, "message");
            self.status(if msg.is_empty() { "切换失败".into() } else { msg.to_string() });
            return;
        }
        self.refresh_audio_cache();
        let label = self.audio_label(&id);
        if let Some(m) = &mut self.manage {
            m.audio_hint = format!("已切到「{}」（保存后，启动该游戏时会自动切换）", label);
        }
        self.status(format!("已切换到「{}」", label));
    }

    /* ============================= 设置弹窗 ============================= */

    fn audio_combo_items(ui: &mut Ui, value: &mut String, first_label: &str, devices: &[(String, String)], default_id: &str) {
        egui::ComboBox::from_id_salt(("settings_audio_combo", value.len()))
            .width(240.0)
            .selected_text(RichText::new(if value.is_empty() {
                first_label.to_string()
            } else {
                devices
                    .iter()
                    .find(|(i, _)| i == value)
                    .map(|(i, n)| {
                        if i == default_id {
                            format!("{}（当前系统默认）", n)
                        } else {
                            n.clone()
                        }
                    })
                    .unwrap_or_else(|| value.clone())
            }))
            .show_ui(ui, |ui| {
                ui.selectable_value(value, String::new(), first_label);
                for (id, name) in devices {
                    let label = if id == default_id { format!("{}（当前系统默认）", name) } else { name.clone() };
                    ui.selectable_value(value, id.clone(), label);
                }
            });
    }

    fn paint_settings_modal(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.settings.take() else { return };
        let mut close = false;
        let mut act: Option<&'static str> = None;
        let mut restore_id: Option<String> = None;
        let card_w = 620.0f32.min(ctx.screen_rect().width() - 80.0);
        let body_max = (ctx.screen_rect().height() * 0.60).max(240.0);

        egui::Area::new(Id::new("settings_modal"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                modal_card_frame().show(ui, |ui| {
                    ui.set_width(card_w);
                    title_row(ui, "设置", &mut close);
                    tab_row(ui, &["常规", "平台与扫描", "音频", "资料", "成就弹窗", "已隐藏"], &mut st.tab);
                    ScrollArea::vertical().max_height(body_max).auto_shrink([false, true]).show(ui, |ui| {
                        match st.tab {
                            0 => {
                                ui.checkbox(&mut st.open_at_login, RichText::new("开机自动启动").size(13.5));
                                ui.checkbox(&mut st.screensaver_on_idle, RichText::new("空闲时启动屏保（轮播已安装游戏的背景图）").size(13.5));
                                ui.horizontal(|ui| {
                                    ui.label("无操作");
                                    ui.add_sized([70.0, 30.0], TextEdit::singleline(&mut st.screensaver_idle_min));
                                    ui.label("分钟后启动屏保");
                                });
                                ui.separator();
                                ui.horizontal(|ui| {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui.add(btn("立即释放内存")).clicked() {
                                            act = Some("trim_mem");
                                        }
                                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                            ui.add(
                                                egui::Label::new(RichText::new(&st.mem_text).size(12.0).color(MUTED))
                                                    .truncate(),
                                            );
                                        });
                                    });
                                });
                                ui.horizontal(|ui| {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui.add(btn("手柄自检")).clicked() {
                                            act = Some("self_test");
                                        }
                                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new("手柄没反应？先自检：确认程序到底有没有收到手柄输入。")
                                                        .size(12.0)
                                                        .color(MUTED),
                                                )
                                                .truncate(),
                                            );
                                        });
                                    });
                                });
                                ui.horizontal(|ui| {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui.add(btn("检查更新")).clicked() {
                                            act = Some("check_update");
                                        }
                                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(format!(
                                                        "当前版本 v{} · 启动时自动检查 GitHub 最新正式版，也可手动检查",
                                                        crate::update::current_version()
                                                    ))
                                                    .size(12.0)
                                                    .color(MUTED),
                                                )
                                                .truncate(),
                                            );
                                        });
                                    });
                                });
                            }
                            1 => {
                                ui.checkbox(
                                    &mut st.start_platform_first,
                                    RichText::new("启动游戏前先启动平台客户端（Epic/战网/育碧/Xbox 未运行时会先拉起来再启动游戏）").size(13.0),
                                );
                                hint(ui, "平台客户端就绪等待（秒）：客户端刚被拉起时，等它完成登录 / DRM 初始化再启动游戏（宁可多等，一次成功）");
                                ui.add_sized([90.0, 30.0], TextEdit::singleline(&mut st.platform_wait));
                                ui.add_space(6.0);
                                hint(ui, "战网启动器路径（国服留空自动探测）");
                                ui.horizontal(|ui| {
                                    if ui.add(btn("选择")).clicked() {
                                        act = Some("pick_bnet");
                                    }
                                    let p = st.bnet_path.clone().unwrap_or_else(|| "自动探测".into());
                                    ui.add(egui::Label::new(RichText::new(p).size(12.0).color(MUTED)).truncate());
                                });
                                section_title(ui, "扫描的启动器 / 商店");
                                ui.checkbox(&mut st.scan_steam, RichText::new("扫描 Steam").size(13.5));
                                ui.checkbox(&mut st.scan_epic, RichText::new("扫描 Epic").size(13.5));
                                ui.checkbox(&mut st.scan_bnet, RichText::new("扫描 战网（含国服）").size(13.5));
                                ui.checkbox(&mut st.scan_ubi, RichText::new("扫描 育碧 Connect").size(13.5));
                                ui.checkbox(&mut st.scan_xbox, RichText::new("扫描 Xbox / Game Pass 游戏（XboxGames 目录）").size(13.5));
                                ui.checkbox(&mut st.scan_xbox_apps, RichText::new("扫描 Microsoft Store / MSIX 游戏（Game Pass 常见）").size(13.5));
                                hint(ui, "扫描项改动后需重启（或点右上角刷新）生效。");
                            }
                            2 => {
                                hint(ui, "默认音频输出通道（作为「默认」基准；游戏结束后会自动切回这里）");
                                ui.horizontal(|ui| {
                                    let mut val = st.default_audio_device.clone();
                                    Self::audio_combo_items(ui, &mut val, "跟随系统（不改动）", &st.audio_devices, &st.audio_default);
                                    if val != st.default_audio_device {
                                        st.default_audio_device = val;
                                    }
                                    if ui.add(btn("切换到该通道")).clicked() {
                                        act = Some("apply_audio");
                                    }
                                    if ui.add(btn("刷新设备")).clicked() {
                                        act = Some("refresh_audio");
                                    }
                                });
                                hint(ui, &st.audio_hint);
                                ui.checkbox(
                                    &mut st.switch_audio,
                                    RichText::new("启动游戏时按游戏设置切换音频通道（游戏进程结束后自动切回默认通道）").size(13.0),
                                );
                                hint(ui, "想让某款游戏用自己的通道（比如耳机）：到「管理 → 启动」里为它单独指定。游戏中切到桌面不会再被改回默认，直到该游戏退出。");
                            }
                            3 => {
                                ui.checkbox(&mut st.cache_images, RichText::new("将封面/背景/徽标缓存到本地（离线可用）").size(13.5));
                                ui.separator();
                                ui.horizontal(|ui| {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui.add_enabled(!st.localize_busy, btn("重新抓取中文名")).clicked() {
                                            act = Some("localize");
                                        }
                                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                            ui.add(
                                                egui::Label::new(RichText::new(&st.meta_text).size(12.0).color(MUTED))
                                                    .truncate(),
                                            );
                                        });
                                    });
                                });
                                if !st.localize_result.is_empty() {
                                    ui.label(RichText::new(&st.localize_result).size(12.0).color(ACCENT));
                                }
                                hint(ui, "资料只影响显示（名称/封面/背景/徽标），不会改变游戏的启动方式。");
                            }
                            4 => {
                                ui.checkbox(
                                    &mut st.ach_toast,
                                    RichText::new("启动 Steam 游戏时显示成就弹窗（只读 Steam 本地数据，不注入游戏）").size(13.0),
                                );
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("弹窗样式").size(13.0));
                                    egui::ComboBox::from_id_salt("ach_toast_style")
                                        .width(190.0)
                                        .selected_text(RichText::new(ach_style_label(&st.ach_style)).size(13.0))
                                        .show_ui(ui, |ui| {
                                            for (val, label) in [
                                                ("wow", "魔兽世界（默认）"),
                                                ("xbox", "Xbox"),
                                                ("playstation", "PlayStation"),
                                                ("steam", "Steam"),
                                                ("nintendo", "Nintendo Switch"),
                                                ("auto", "自动（Steam 风格）"),
                                            ] {
                                                ui.selectable_value(&mut st.ach_style, val.to_string(), label);
                                            }
                                        });
                                });
                                hint(ui, "魔兽世界样式 1:1 复刻正式服成就提示条（310×101 框体、图标框、金翼盾牌、发光与扫光）；Xbox / PlayStation / Steam / Nintendo 样式移植自 Achievement Customizer 的主题配色、圆角与入场动画（展开 / 下落 / 滑入 / 淡入）。");
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("弹窗位置").size(13.0));
                                    egui::ComboBox::from_id_salt("ach_toast_pos")
                                        .width(170.0)
                                        .selected_text(RichText::new(ach_pos_label(&st.ach_position)).size(13.0))
                                        .show_ui(ui, |ui| {
                                            for (val, label) in [
                                                ("bottom-right", "右下角"),
                                                ("bottom-center", "底部居中"),
                                                ("top-right", "右上角"),
                                                ("top-left", "左上角"),
                                            ] {
                                                ui.selectable_value(&mut st.ach_position, val.to_string(), label);
                                            }
                                        });
                                });
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("弹窗缩放").size(13.0));
                                    ui.add(egui::Slider::new(&mut st.ach_scale, 0.6..=2.0).fixed_decimals(1));
                                    ui.label(RichText::new("（实际大小还会乘以系统 DPI 缩放）").size(12.0).color(MUTED));
                                });
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("背景透明度").size(13.0));
                                    ui.spacing_mut().slider_width = 280.0;
                                    let resp = ui.add(
                                        egui::Slider::new(&mut st.ach_opacity, 0.0..=100.0)
                                            .step_by(1.0)
                                            .suffix("%")
                                            .fixed_decimals(0),
                                    );
                                    // 拖动时按整数百分比吸附，避免出现 43.7% 这类小数
                                    if resp.changed() {
                                        st.ach_opacity = st.ach_opacity.round().clamp(0.0, 100.0);
                                    }
                                });
                                hint(ui, "拖动滑条选择 0%–100%：0% 只剩图标、文字与盾牌，100% 为样式原始效果（只影响背景，图标 / 文字 / 盾牌始终不透明）。");
                                ui.add_space(4.0);
                                ui.checkbox(
                                    &mut st.ach_shot,
                                    RichText::new("成就弹窗时自动截图（截取游戏画面并合成弹窗，按游戏分文件夹保存）").size(13.0),
                                );
                                hint(ui, &format!("截图保存到：{}", st.ach_shots_dir));
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    if ui.add(btn("预览弹窗")).clicked() {
                                        act = Some("preview_ach");
                                    }
                                    if ui.add(btn("打开截图文件夹")).clicked() {
                                        act = Some("open_ach_shots");
                                    }
                                });
                                hint(ui, "预览会在桌面弹出约 6 秒的示例弹窗，无需启动游戏；预览不会保存截图。游戏详情页也有「截图」按钮，可直接打开该游戏的截图文件夹。");
                                section_title(ui, "数据来源与注意事项");
                                hint(ui, &st.ach_steam_text);
                                hint(ui, "解锁检测读取 Steam 本地文件（UserGameStats / UserGameStatsSchema / achievementscache），首次进入游戏时把已解锁列表记为基线，之后只对新解锁弹窗；全球解锁百分比来自 Steam 公开接口并缓存在本机，断网时用旧缓存。");
                                hint(ui, "为避免同时出现两个成就弹窗，请在 Steam 设置 → 通知 中关闭 Steam 原生成就通知。弹窗是独立置顶窗口，独占全屏（DX9/10/11）的游戏画面下不会显示，请把游戏设为无边框全屏或窗口化；Big Picture 大屏模式同样可以覆盖。");
                            }
                            _ => {
                                ui.label(RichText::new("已隐藏的游戏").font(bold_font(14.0)));
                                ui.add_space(4.0);
                                if st.hidden.is_empty() {
                                    hint(ui, "暂无隐藏的游戏");
                                } else {
                                    for h in st.hidden.clone() {
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new(backend::get_str(&h, "name")).size(13.0));
                                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                if ui.add(btn("恢复显示")).clicked() {
                                                    restore_id = Some(backend::get_str(&h, "id").to_string());
                                                }
                                            });
                                        });
                                    }
                                }
                            }
                        }
                    });
                    ui.add_space(6.0);
                    ui.separator();
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(btn_primary("保存设置")).clicked() {
                            act = Some("save");
                        }
                    });
                });
            });

        if close {
            return;
        }
        self.settings = Some(st);
        if let Some(id) = restore_id {
            self.backend.unhide_game(&id);
            self.refresh_list();
            if let Some(st) = &mut self.settings {
                st.hidden = self.backend.hidden_list();
            }
            return;
        }
        if let Some(a) = act {
            match a {
                "save" => self.save_settings_modal(),
                "trim_mem" => {
                    let m = self.backend.trim_memory_manual();
                    self.images.clear_big();
                    let total = backend::get_i64(&m, "totalMB");
                    if let Some(st) = &mut self.settings {
                        st.mem_text = format!(
                            "当前占用 {} MB（主 {} · 界面 {} · GPU {}）",
                            total,
                            backend::get_i64(&m, "mainMB"),
                            backend::get_i64(&m, "rendererMB"),
                            backend::get_i64(&m, "gpuMB")
                        );
                    }
                    self.status(format!("已释放内存，当前占用 {} MB", total));
                }
                "self_test" => {
                    self.settings = None;
                    self.gamepad_modal = true;
                }
                "check_update" => {
                    self.status("正在检查更新…");
                    self.backend.check_update_async(true);
                }
                "preview_ach" => self.preview_ach_toast(),
                "open_ach_shots" => self.open_ach_shots_dir(),
                "pick_bnet" => {
                    if let Some(p) = pick_exe_file() {
                        if let Some(st) = &mut self.settings {
                            st.bnet_path = Some(p);
                        }
                    }
                }
                "apply_audio" => {
                    let sel = self.settings.as_ref().map(|s| s.default_audio_device.clone()).unwrap_or_default();
                    if sel.is_empty() {
                        self.status("请先选择一个音频输出通道");
                    } else {
                        self.status("正在切换系统默认音频通道…");
                        let r = self.backend.audio_apply(&sel);
                        if !backend::get_bool(&r, "ok", false) {
                            let msg = backend::get_str(&r, "message");
                            self.status(if msg.is_empty() { "切换失败".into() } else { msg.to_string() });
                        } else {
                            self.refresh_audio_cache();
                            let def_name = self.audio_label(&self.audio_default.clone());
                            let count = self.audio_devices.len();
                            let hint_txt = format!(
                                "已切换。当前系统默认：{}。保存设置后该通道会记为「默认通道」。",
                                def_name
                            );
                            if let Some(st) = &mut self.settings {
                                st.audio_devices = self.audio_devices.clone();
                                st.audio_default = self.audio_default.clone();
                                st.audio_hint = format!("共 {} 个可用输出设备。当前系统默认：{}", count.max(1), def_name);
                                st.audio_hint = hint_txt;
                            }
                            self.status(format!("系统默认音频已切到「{}」", def_name));
                        }
                    }
                }
                "refresh_audio" => {
                    let r = self.refresh_audio_cache();
                    let ok = backend::get_bool(&r, "ok", false);
                    let devices = self.audio_devices.clone();
                    let default = self.audio_default.clone();
                    let def_name = self
                        .audio_devices
                        .iter()
                        .find(|(i, _)| i == &default)
                        .map(|(_, n)| n.clone())
                        .unwrap_or_else(|| "未知设备".into());
                    if let Some(st) = &mut self.settings {
                        st.audio_devices = devices.clone();
                        st.audio_default = default.clone();
                        st.audio_ok = ok;
                        st.audio_hint = if !ok {
                            "读取音频设备失败（该功能仅支持 Windows）".into()
                        } else if devices.is_empty() {
                            "没有检测到可用的音频输出设备".into()
                        } else {
                            format!("共 {} 个可用输出设备。当前系统默认：{}", devices.len(), def_name)
                        };
                    }
                    self.status("音频设备已刷新");
                }
                "localize" => {
                    if let Some(st) = &mut self.settings {
                        st.localize_busy = true;
                        st.localize_result = "正在重新抓取中文名…".into();
                    }
                    self.backend.localize_now_async();
                }
                _ => {}
            }
        }
    }

    /* ============================= 添加弹窗 ============================= */

    fn paint_add_modal(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.add.take() else { return };
        let mut close = false;
        let mut act: Option<&'static str> = None;
        let card_w = 560.0f32.min(ctx.screen_rect().width() - 80.0);
        let body_max = (ctx.screen_rect().height() * 0.68).max(260.0);

        egui::Area::new(Id::new("add_modal"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                modal_card_frame().show(ui, |ui| {
                    ui.set_width(card_w);
                    title_row(ui, "手动添加游戏", &mut close);
                    ScrollArea::vertical().max_height(body_max).auto_shrink([false, true]).show(ui, |ui| {
                        ui.label(RichText::new("游戏名称").size(13.0).color(MUTED));
                        ui.add_sized([ui.available_width(), 34.0], TextEdit::singleline(&mut st.name).hint_text("例如：我的单机游戏"));
                        ui.add_space(8.0);
                        ui.label(RichText::new("可执行文件").size(13.0).color(MUTED));
                        ui.horizontal(|ui| {
                            if ui.add(btn("选择 .exe")).clicked() {
                                act = Some("pick_exe");
                            }
                            let p = st.exe.clone().unwrap_or_default();
                            ui.add(egui::Label::new(RichText::new(if p.is_empty() { "未选择".into() } else { p }).size(12.0).color(MUTED)).truncate());
                        });
                        ui.add_space(8.0);
                        ui.label(RichText::new("启动参数（可选 · 模拟器游戏填这里）").size(13.0).color(MUTED));
                        ui.add_sized([ui.available_width(), 34.0], TextEdit::singleline(&mut st.launch_args).hint_text("模拟器示例：--no-gui \"%RPCS3_GAMEID%:BCAS20097\""));
                        ui.horizontal(|ui| {
                            for arg in ["--no-gui", "--fullscreen"] {
                                if ui.add(egui::Button::new(RichText::new(arg).size(11.5).color(MUTED)).fill(PANEL2).corner_radius(CornerRadius::same(12))).clicked() {
                                    let cur = st.launch_args.trim().to_string();
                                    if !cur.split_whitespace().any(|x| x == arg) {
                                        st.launch_args = if cur.is_empty() { arg.to_string() } else { format!("{} {}", cur, arg) };
                                    }
                                }
                            }
                        });
                        hint(ui, "模拟器游戏：可执行文件选模拟器本体（如 rpcs3.exe），这里填这款游戏的启动参数，管家会原样传给模拟器 —— 效果等同桌面快捷方式。普通游戏留空即可。");
                        ui.add_space(8.0);
                        hint(ui, "Steam appid（可选，用于从 Steam/SteamGridDB 补全中文名、封面、背景、徽标，并可按它拉取全部 DLC 清单；不影响启动方式）");
                        ui.horizontal(|ui| {
                            let bw = 92.0;
                            let w = (ui.available_width() - bw - 8.0).max(100.0);
                            ui.add_sized([w, 34.0], TextEdit::singleline(&mut st.appid).hint_text("如 730"));
                            if ui.add_enabled(!st.busy, egui::Button::new(RichText::new(if st.busy { "查询中…" } else { "查询信息" }))).clicked() {
                                act = Some("query_meta");
                            }
                        });
                        if let Some(meta) = &st.meta {
                            ui.add_space(8.0);
                            egui::Frame::new().fill(PANEL2).stroke(Stroke::new(1.0_f32, BORDER)).corner_radius(CornerRadius::same(12)).inner_margin(12.0).show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    preview_image(&mut self.images, ui, backend::get_str(meta, "cover"), 96.0, 138.0, (220, 330), 8);
                                    ui.add_space(4.0);
                                    ui.vertical(|ui| {
                                        let name = backend::get_str(meta, "name");
                                        ui.label(RichText::new(if name.is_empty() { "(无名)" } else { name }).font(bold_font(16.0)).color(TEXT));
                                        let src = if backend::get_str(meta, "source") == "steamgriddb" { "SteamGridDB" } else { "Steam CDN" };
                                        ui.label(RichText::new(format!("来源：{}", src)).size(12.0).color(MUTED));
                                        let logo = backend::get_str(meta, "logo");
                                        if !logo.is_empty() {
                                            preview_image(&mut self.images, ui, logo, 180.0, 44.0, (400, 120), 4);
                                        }
                                    });
                                });
                            });
                        }
                        ui.add_space(8.0);
                        ui.label(RichText::new("自定义封面图（可选，留空则用查询到的）").size(13.0).color(MUTED));
                        ui.horizontal(|ui| {
                            if ui.add(btn("选择图片")).clicked() {
                                act = Some("pick_cover");
                            }
                            let p = st.cover.clone().unwrap_or_default();
                            ui.add(egui::Label::new(RichText::new(if p.is_empty() { "未选择".into() } else { p }).size(12.0).color(MUTED)).truncate());
                        });
                    });
                    ui.add_space(6.0);
                    ui.separator();
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(btn_primary("添加")).clicked() {
                            act = Some("save");
                        }
                    });
                });
            });

        if close {
            return;
        }
        self.add = Some(st);
        if let Some(a) = act {
            match a {
                "pick_exe" => {
                    if let Some(p) = pick_exe_file() {
                        if let Some(st) = &mut self.add {
                            st.exe = Some(p);
                        }
                    }
                }
                "pick_cover" => {
                    if let Some(p) = pick_image_file() {
                        if let Some(st) = &mut self.add {
                            st.cover = Some(p);
                        }
                    }
                }
                "query_meta" => {
                    let appid = self.add.as_ref().map(|a| a.appid.trim().to_string()).unwrap_or_default();
                    if appid.is_empty() || !appid.chars().all(|c| c.is_ascii_digit()) {
                        self.status("appid 必须是数字");
                    } else {
                        self.status("正在查询游戏信息…");
                        if let Some(st) = &mut self.add {
                            st.busy = true;
                        }
                        self.backend.metadata_async("add", appid, true);
                    }
                }
                "save" => self.save_add_modal(),
                _ => {}
            }
        }
    }

    fn save_add_modal(&mut self) {
        let Some(st) = self.add.take() else { return };
        let name = st.name.trim().to_string();
        if name.is_empty() {
            self.add = Some(st);
            self.status("请填写游戏名称");
            return;
        }
        let Some(exe) = st.exe.clone() else {
            self.add = Some(st);
            self.status("请选择可执行文件");
            return;
        };
        let mut rec = json!({
            "name": name,
            "executable": exe,
            "cover": st.cover.clone().map(|c| json!(c)).unwrap_or(Value::Null),
            "launchCommand": Value::Null
        });
        let args = st.launch_args.trim();
        if !args.is_empty() {
            rec["launchArgs"] = json!(args);
        }
        if !st.appid.trim().is_empty() {
            rec["appid"] = json!(st.appid.trim());
        }
        self.backend.add_manual_game(rec);
        self.refresh_list();
        self.status(format!("已添加《{}》", name));
    }

    /* ============================= 扫描文件夹弹窗 ============================= */

    fn paint_scan_modal(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.scan.take() else { return };
        let mut close = false;
        let mut act: Option<&'static str> = None;
        let card_w = 620.0f32.min(ctx.screen_rect().width() - 80.0);

        egui::Area::new(Id::new("scan_modal"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                modal_card_frame().show(ui, |ui| {
                    ui.set_width(card_w);
                    title_row(ui, "扫描文件夹添加游戏", &mut close);
                    ui.label(RichText::new("选择游戏所在文件夹（自动查找其中的 .exe）").size(13.0).color(MUTED));
                    ui.horizontal(|ui| {
                        if ui.add_enabled(!st.scanning, btn("选择文件夹")).clicked() {
                            act = Some("pick_folder");
                        }
                        let p = if st.scanning { "正在扫描文件夹…".to_string() } else { st.folder.clone() };
                        ui.add(egui::Label::new(RichText::new(p).size(12.0).color(MUTED)).truncate());
                    });
                    ui.add_space(6.0);
                    egui::Frame::new().fill(PANEL2).stroke(Stroke::new(1.0_f32, BORDER)).corner_radius(CornerRadius::same(12)).inner_margin(8.0).show(ui, |ui| {
                        ScrollArea::vertical().max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
                            if st.results.is_empty() {
                                ui.label(RichText::new("尚未扫描").size(12.0).color(MUTED));
                            }
                            for (checked, name, path) in st.results.iter_mut() {
                                ui.horizontal(|ui| {
                                    ui.checkbox(checked, "");
                                    ui.label(RichText::new(name.as_str()).font(bold_font(13.5)).color(TEXT));
                                    ui.add(egui::Label::new(RichText::new(path.as_str()).size(11.5).color(MUTED)).truncate());
                                });
                            }
                        });
                    });
                    ui.add_space(6.0);
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("共找到 {} 个可执行文件", st.results.len())).size(12.0).color(MUTED));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(btn_primary("导入选中")).clicked() {
                                act = Some("import");
                            }
                        });
                    });
                });
            });

        if close {
            return;
        }
        self.scan = Some(st);
        if let Some(a) = act {
            match a {
                "pick_folder" => {
                    if let Some(folder) = pick_folder() {
                        if let Some(st) = &mut self.scan {
                            st.folder = folder.clone();
                            st.results.clear();
                            st.scanning = true;
                        }
                        self.status("正在扫描文件夹…");
                        self.backend.scan_folder_async(folder);
                    }
                }
                "import" => {
                    let checked: Vec<Value> = self
                        .scan
                        .as_ref()
                        .map(|s| {
                            s.results
                                .iter()
                                .filter(|(c, _, _)| *c)
                                .map(|(_, name, path)| json!({ "name": name, "path": path }))
                                .collect()
                        })
                        .unwrap_or_default();
                    if checked.is_empty() {
                        self.status("请先勾选要添加的游戏");
                    } else {
                        let n = self.backend.add_games(&checked);
                        self.scan = None;
                        self.refresh_list();
                        self.status(format!("已导入 {} 款游戏", n));
                    }
                }
                _ => {}
            }
        }
    }

    /* ============================= 存档目录弹窗 ============================= */

    fn paint_save_modal(&mut self, ctx: &egui::Context) {
        let Some(st) = self.save.take() else { return };
        let mut close = false;
        let mut act: Option<&'static str> = None;
        let mut open_path: Option<String> = None;
        let open_dir: Option<String> = None;
        let card_w = 580.0f32.min(ctx.screen_rect().width() - 80.0);

        egui::Area::new(Id::new("save_modal"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                modal_card_frame().show(ui, |ui| {
                    ui.set_width(card_w);
                    title_row(ui, &format!("存档目录 · {}", st.game_name), &mut close);
                    hint(ui, &st.hint);
                    ui.add_space(4.0);
                    ScrollArea::vertical().max_height(260.0).auto_shrink([false, true]).show(ui, |ui| {
                        for d in &st.dirs {
                            let path = backend::get_str(d, "path").to_string();
                            let exists = backend::get_bool(d, "exists", false);
                            let source = backend::get_str(d, "source").to_string();
                            let entries = backend::get_i64(d, "entries");
                            let lm = d.get("lastModified").and_then(|v| v.as_i64()).unwrap_or(0);
                            let when = if lm > 0 {
                                use chrono::TimeZone;
                                chrono::Local
                                    .timestamp_millis_opt(lm)
                                    .single()
                                    .map(|dt| format!("{} 年 {}/{}", dt.year(), dt.month(), dt.day()))
                                    .unwrap_or_default()
                            } else {
                                String::new()
                            };
                            let meta = format!(
                                "{}{}{}",
                                source,
                                if entries > 0 { format!(" · {} 项", entries) } else { String::new() },
                                if when.is_empty() { String::new() } else { format!(" · 更新于 {}", when) }
                            );
                            let resp = egui::Frame::new()
                                .fill(PANEL2)
                                .stroke(Stroke::new(1.0_f32, BORDER))
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(10.0)
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.vertical(|ui| {
                                            ui.add(egui::Label::new(RichText::new(&path).size(12.5).color(TEXT)).wrap());
                                            ui.label(RichText::new(&meta).size(11.0).color(MUTED));
                                        });
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if exists {
                                                ui.label(RichText::new("打开").size(12.0).color(ACCENT));
                                            } else {
                                                ui.label(RichText::new("不存在").size(11.0).color(MUTED));
                                            }
                                        });
                                    });
                                })
                                .response;
                            if resp.interact(Sense::click()).clicked() {
                                if exists {
                                    open_path = Some(path.clone());
                                } else {
                                    act = Some("missing_dir");
                                }
                            }
                        }
                    });
                    ui.label(RichText::new(&st.online_hint).size(11.5).color(MUTED));
                    ui.add_space(6.0);
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.add(btn("手动指定目录…")).clicked() {
                            act = Some("manual");
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(btn_primary("SteamDB 查询")).clicked() {
                                act = Some("search_steamdb");
                            }
                            if ui.add(btn("网页搜索")).clicked() {
                                act = Some("search_web");
                            }
                        });
                    });
                });
            });

        if close {
            return;
        }
        self.save = Some(st);
        if let Some(p) = open_path {
            let id = self.save.as_ref().map(|s| s.id.clone()).unwrap_or_default();
            let r = self.backend.open_save_dir(&id, Some(p));
            if backend::get_bool(&r, "ok", false) {
                self.save = None;
                self.status("已打开存档目录");
            } else {
                self.status(backend::get_str(&r, "message").to_string());
            }
            return;
        }
        if let Some(a) = act {
            let id = self.save.as_ref().map(|s| s.id.clone()).unwrap_or_default();
            match a {
                "missing_dir" => self.status("该目录不存在"),
                "manual" => {
                    if let Some(p) = pick_folder() {
                        self.backend.set_game_config(&id, json!({ "saveDir": p }));
                        let r = self.backend.open_save_dir(&id, Some(p.clone()));
                        self.save = None;
                        if backend::get_bool(&r, "ok", false) {
                            self.status("已指定并打开存档目录");
                        } else {
                            let msg = backend::get_str(&r, "message");
                            self.status(if msg.is_empty() { "打开失败".into() } else { msg.to_string() });
                        }
                        self.refresh_list();
                        let _ = open_dir;
                    }
                }
                "search_steamdb" | "search_web" => {
                    let engine = if a == "search_web" { "search" } else { "steamdb" };
                    let r = self.backend.search_save_online(Some(&id), Some(engine));
                    if backend::get_bool(&r, "ok", false) {
                        self.status(format!("已在浏览器打开查询：「{}」", backend::get_str(&r, "term")));
                    } else {
                        self.status(backend::get_str(&r, "message").to_string());
                    }
                }
                _ => {}
            }
        }
    }

    /* ============================= 启动选项确认弹窗 ============================= */

    fn paint_launch_args_modal(&mut self, ctx: &egui::Context) {
        let Some(mut la) = self.launch_args.take() else { return };
        let mut close = false;
        let mut go = false;
        let card_w = 480.0f32.min(ctx.screen_rect().width() - 80.0);

        egui::Area::new(Id::new("launch_args_modal"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                modal_card_frame().show(ui, |ui| {
                    ui.set_width(card_w);
                    title_row(ui, &format!("启动选项 · {}", la.game_name), &mut close);
                    hint(ui, "可临时修改本次启动参数；留空即直接启动。");
                    ui.add_sized([ui.available_width(), 34.0], TextEdit::singleline(&mut la.args).hint_text("例如：-windowed -novid"));
                    ui.add_space(6.0);
                    ui.separator();
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(btn_primary("▶ 启动游戏")).clicked() {
                            go = true;
                        }
                    });
                });
            });

        if close {
            return;
        }
        if go {
            let args = la.args.trim().to_string();
            self.launch(&la.id, Some(args));
            return;
        }
        self.launch_args = Some(la);
    }

    /* ============================= 电源确认弹窗 ============================= */

    fn paint_power_confirm(&mut self, ctx: &egui::Context) {
        let Some(action) = self.power_confirm else { return };
        let (title, text, confirm_label) = match action {
            "restart" => ("重启 PC Game Master", "将重新启动 PC Game Master；配置、已绑定设置与游玩记录都会保留。", "重启"),
            "quit" => ("关闭 PC Game Master", "将退出 PC Game Master。正在运行的游戏不会受影响。", "关闭"),
            _ => ("关机", "系统将在 10 秒后关机。这 10 秒内可以点底部的「取消关机」撤回。", "关机"),
        };
        let mut close = false;
        let mut confirm = false;
        let card_w = 420.0f32.min(ctx.screen_rect().width() - 80.0);
        egui::Area::new(Id::new("power_confirm"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                modal_card_frame().show(ui, |ui| {
                    ui.set_width(card_w);
                    title_row(ui, title, &mut close);
                    hint(ui, text);
                    ui.add_space(8.0);
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(egui::Button::new(RichText::new(confirm_label).color(Color32::WHITE)).fill(DANGER).stroke(Stroke::new(1.0_f32, DANGER)))
                                .clicked()
                            {
                                confirm = true;
                            }
                            if ui.add(btn("取消")).clicked() {
                                close = true;
                            }
                        });
                    });
                });
            });
        if confirm {
            self.run_power_confirm();
        } else if close {
            self.power_confirm = None;
        }
    }

    /* ============================= 手柄自检弹窗 ============================= */

    fn paint_gamepad_modal(&mut self, ctx: &egui::Context) {
        let mut close = false;
        let card_w = 560.0f32.min(ctx.screen_rect().width() - 80.0);
        let names = self.gp_names.clone();
        let buttons = self.gp_buttons.clone();
        let axes = self.gp_axes.clone();
        egui::Area::new(Id::new("gamepad_modal"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                modal_card_frame().show(ui, |ui| {
                    ui.set_width(card_w);
                    title_row(ui, "手柄自检", &mut close);
                    if names.is_empty() {
                        ui.label(RichText::new("程序没有检测到任何手柄。").font(bold_font(14.0)).color(DANGER));
                        ui.add_space(4.0);
                        hint(ui, "如果手柄已连上（灯亮、系统里也能看到），说明输入在系统层被转成了鼠标键盘——这正是「摇杆移动鼠标、A 变成鼠标左键」的原因。按下方提示关掉 Game Bar 的「手柄光标」即可解决。");
                        hint(ui, "若关掉后仍是空列表，再依次排查：完全退出 Steam（「桌面布局」会全局接管手柄）、DS4Windows / reWASD / 手柄厂商工具里的「鼠标模式」、重新插拔 USB 或重连蓝牙。");
                        ui.add_space(8.0);
                        egui::Frame::new().fill(rgba(Color32::from_rgb(255, 193, 94), 16)).stroke(Stroke::new(1.0_f32, rgba(Color32::from_rgb(255, 193, 94), 90))).corner_radius(CornerRadius::same(12)).inner_margin(12.0).show(ui, |ui| {
                            ui.label(RichText::new("摇杆一动鼠标就飘、A 键变成鼠标左键？").font(bold_font(13.0)).color(Color32::from_rgb(0xff, 0xd2, 0x8a)));
                            hint(ui, "这说明手柄输入在系统层就被转成了鼠标键盘，程序根本收不到手柄（所以上面的列表是空的）。最常见的原因是 Windows Game Bar 的「手柄光标」功能：");
                            hint(ui, "1. 按 Win + G 打开 Game Bar\n2. 点齿轮 设置 → 更多设置 → 输入\n3. 关掉「手柄光标 / Gamepad cursor」\n4. 同时关掉「在支持的应用程序上自动开启并记住我的选择」（不关这条，它会按应用自动重新打开）");
                        });
                    } else {
                        hint(ui, "检测到的手柄如下。请依次按方向键 / A / B，下方对应按键会实时亮起；能亮说明程序已收到手柄，界面也应能用手柄操作。");
                        ScrollArea::vertical().max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
                            for (idx, name) in &names {
                                egui::Frame::new().fill(PANEL2).stroke(Stroke::new(1.0_f32, BORDER)).corner_radius(CornerRadius::same(10)).inner_margin(10.0).show(ui, |ui| {
                                    ui.label(RichText::new(format!("#{} {}", idx, name)).font(bold_font(13.0)).color(TEXT));
                                    let mask = *buttons.get(idx).unwrap_or(&0);
                                    ui.horizontal_wrapped(|ui| {
                                        for b in 0..16u32 {
                                            let on = (mask >> b) & 1 != 0;
                                            let (r, _) = ui.allocate_exact_size(egui::vec2(22.0, 20.0), Sense::hover());
                                            let fill = if on { ACCENT2 } else { rgba(Color32::WHITE, 14) };
                                            let stroke = Stroke::new(1.0_f32, if on { ACCENT } else { BORDER });
                                            ui.painter().rect(r, CornerRadius::same(4), fill, stroke, StrokeKind::Inside);
                                            ui.painter().text(r.center(), Align2::CENTER_CENTER, b.to_string(), normal_font(10.5), if on { Color32::WHITE } else { MUTED });
                                        }
                                    });
                                    let a = axes.get(idx).copied().unwrap_or([0.0; 12]);
                                    ui.label(RichText::new(format!("左摇杆 X {:.2} / Y {:.2} · 方向键 X {:.2} / Y {:.2}", a[0], a[1], a[2], a[3])).size(11.0).color(MUTED));
                                });
                            }
                        });
                    }
                    ui.add_space(6.0);
                    ui.separator();
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(btn_primary("关闭")).clicked() {
                            close = true;
                        }
                    });
                });
            });
        if close {
            self.gamepad_modal = false;
        }
    }
}
