# Kimi 额度桌宠 · Rust 原生重写版

[English](README.md) · **简体中文**

用 **Rust + 原生 Win32 / GDI+ / WinHTTP / MCI** 重写的 Kimi 会员额度桌面挂件。参考并兼容 [SymeZhao/Kimi-Quota-Pet](https://github.com/SymeZhao/Kimi-Quota-Pet) 的取数口径、立绘与交互，针对原版（PowerShell + 内嵌 C#）的性能与结构问题做了全面优化。

## 立即使用

- 双击 `启动Kimi额度宠物Rust.vbs` 静默启动，或直接双击 `kimi-quota-pet.exe`。
- **单文件绿色免安装**：4 张 Standard 立绘、4 张 Micro 立绘、托盘图标、`hit.mp3` 音效全部内嵌进 exe，首次运行只在 exe 同目录释放 `hit.mp3`、`pet.ico`（供系统加载），配置写到同目录 `settings.json`。
- **不需要 API Key**：直接读 Kimi Code OAuth 登录态（`~/.kimi-code/credentials/kimi-code.json`），调官方 `GET https://api.kimi.com/coding/v1/usages`；也可自动回退到 Kimi Code API Key（环境变量 `DSHPET_KIMI_CODE_KEY` 或同目录 `kimi_code_key.txt`）和 Kimi 桌面版 leveldb 登录态。
- 角色立绘版权归原项目作者，不适用 MIT（与原项目约定一致，见 `LICENSE` 末尾素材说明）。

## 交互说明

| 操作 | 效果 |
| --- | --- |
| 左键按住拖动 | 移动立绘；`左/右下角` 模式下松手会吸附到对应角落（带缓动）并决定朝向 |
| 超过屏幕中线 / 翻转菜单 | 人物自动镜像转向，平板上的数字和圆环百分比始终正立 |
| 滚轮悬停在立绘上 | 快速放大/缩小尺寸（20px 步进）并记忆 |
| 右键（立绘上或托盘图标） | 打开右键菜单：立即刷新、测试扣费、连续演示、Standard / Micro 模式、三档尺寸或自定义像素、左/右下/自由位置、翻转立绘、月之暗面/月之亮面、声音与音量、开机自启、退出 |
| 双击托盘图标 | 播放 1 次扣费演出 |

- **Standard / Micro 独立记忆**：Standard 记住 `px` 与停靠角 `corner`；Micro（无平板坐姿笔记本立绘）记住自己的 `micro_px`、`micro_pos_x/y` 和 `micro_flip`。来回切换完整恢复，互不污染。
- **进度对照**：月度条与 5h 环都是「颜色 = 已用额度，细刻度 = 已流逝时间」，颜色未追上刻度代表消耗慢于时间。
- **表情**：常态微笑 / 扣费忍痛（红闪+抖动+描边飘字 `-0.01%`）/ 额度见底含泪（套餐剩余 ≤10% 或额外额度 ≤¥5）/ 断线死鱼眼。夜间 23:00–06:00 常态换担忧表情（可在 `settings.json` 关闭或改时段）。
- **取数与 Token**：Kimi Code `access_token` 剩余 ≤60 秒时自动用 `refresh_token` 换票，并以「仅当磁盘 `refresh_token` 未被 Kimi Code 改动」为前提原子写回凭据文件；遇 `401` 强制自续期重试一次。桌面版 token 只在内存中自续期，绝不写回 leveldb。日志绝不输出 token 或原始响应体。

## 相比 PowerShell 原版的优化

1. **原生编译单 exe，启动免编译**：不再每次启动现场 `Add-Type` 编译一万多行 C#，也没有 PowerShell 宿主开销和运行时编译触发的杀软误报风险。
2. **小窗口而非全屏画布**：窗口仅包裹立绘 + 圆环外扩 + 少量边距（340px 尺寸下窗口仅 `411×380`），彻底去掉全虚拟屏大位图与全屏 `UpdateLayeredWindow` 合成。
3. **绘制直接进 DIB**：GDI+ 直接画在 32 位分层窗口的 DIB 内存 DC 上，省掉原版每帧逐像素预乘拷贝循环。
4. **后台线程只做网络，UI 状态只在主线程改**：HTTP 拉取在独立线程，通过 `mpsc` 通道 + `PostMessage` 唤醒主线程消费；菜单“立即刷新”通过原子标志即时唤醒，不卡界面。
5. **动态定时器，空闲近零 CPU**：动画期间 16ms 帧率，空闲自动降到 500ms，实测空闲 5 秒 CPU 增量为 `0.000s`。
6. **逐像素点击穿透**：`WM_NCHITTEST` 根据立绘 alpha 网格与圆环区域判断，透明区域返回 `HTTRANSPARENT`；平时鼠标点击不抢键盘焦点（`WM_MOUSEACTIVATE`），但右键菜单能正常获得前台焦点并随时 ESC / 点外面关闭。
7. **拖拽防卡死与 DPI 自管**：监听 `WM_CAPTURECHANGED` / `WM_CANCELMODE` 并在移动时校验 `MK_LBUTTON` 仍按住，丢失 mouseup 立即自愈；`WM_DPICHANGED` 自管尺寸，防止 Windows 默认处理擅自缩放窗口导致与画布错位。
8. **日志 2MB 滚动 + 重复去重**：`kimi_pet_rs.log` 超 2MB 自动滚动保留一个 `.1` 备份，连续相同日志合并计数。
9. **配置原子写入与热重载**：`settings.json` 临时文件 + `MoveFileExW` 原子替换；外部编辑 `settings.json` 约 1 秒自动生效。
10. **自检退出码可信**：`--selftest` / `--diag` 成功退出码 `0`、失败非 `0`。

实测对比（本机双屏环境）：

| 指标 | 原版 PowerShell+C#（170px） | Rust 版（340px，像素面积更大） |
| --- | --- | --- |
| 工作集内存 | ~233 MB | ~62 MB |
| 私有内存 | ~196 MB | ~37 MB |
| 空闲单核 CPU | ~3.4% | ~0.0% |

## 命令行自检与调试

以下参数退出码均真实反映成功/失败：

```powershell
# 在线拉取一次真实额度（结果同时写入 exe 目录 _diag.txt）
.\kimi-quota-pet.exe --diag

# 离线自检 + 渲染 6 种状态样张 PNG（可用 --out-dir 指定输出目录）
.\kimi-quota-pet.exe --selftest --out-dir=D:\rust\selftest_shots

# 单元测试
cargo test
```

## 自定义立绘与皮肤

在 exe 同目录放置外部 PNG 即可覆盖内嵌素材（无需重编译）：

- `sprites/expression_11.png`（常态）、`expression_22.png`（忍痛）、`expression_12.png`（担心）、`expression_21.png`（离线），建议 1024×1024 同姿态对齐。
- Micro 模式对应 `sprites_micro/` 下同名四张。

## 从源码构建

任意常规安装 Rust 环境的机器，直接运行标准命令即可（默认 MSVC 工具链最省事；GNU 工具链也可编译，找不到 `windres` 时 `build.rs` 会自动跳过 exe 内嵌图标而不是报错中断）：

```powershell
cargo test
cargo build --release
# 产物在 target/release/kimi-quota-pet.exe
```

本工作站额外提供了本地辅助脚本（工具链、缓存与构建产物都放在 `D:\rust` 下，避免中文路径触发 MinGW `ld.exe` 编码问题）：

- PowerShell 一键构建并把 exe 复制到本目录（需先退出正在运行的桌宠，否则覆盖 exe 会报占用）：
  `powershell -ExecutionPolicy Bypass -File .\build.ps1`
- Git Bash 一键构建（参数透传给 cargo）：
  `./build.sh build --release`（本机产物在 `D:\rust\target\kimi-quota-pet\release\kimi-quota-pet.exe`）

## 许可证与致谢

- **Rust 源码**：MIT License（见 `LICENSE`，保留了上游 VK-1 与 Kimi-Quota-Pet 的版权声明）。
- **角色立绘（`assets/` 内 PNG、`pet.ico`）与音效**：立绘为上游作者原创素材，**不适用代码 MIT 许可**，转载/二次分发请先向上游作者确认；`hit.mp3` 取自 VK-1（MIT）。
- 上游参考：[SymeZhao/Kimi-Quota-Pet](https://github.com/SymeZhao/Kimi-Quota-Pet)、[VKmich16/VK-1](https://github.com/VKmich16/VK-1)。

## 本分支新增：官方 Kimi 蓝球角色与同屏陪伴

- 右键 →「角色 / 模式」可在 `Standard（立绘举牌读数）`、`Micro（坐姿笔记本立绘）`、`Kimi 蓝球（官方帧动画）` 三种形象间切换；立绘原有的平板双读数与 5h 圆环口径完全不变。
- 右键 →「蓝球与陪伴」→「同屏陪伴蓝球」可让立绘与蓝球同时挂在桌面；蓝球是独立透明置顶窗口，可单独拖动、滚轮缩放（80–360px）与右键调尺寸，立绘与蓝球共享同一份每 10 秒的额度查询结果，不会重复请求 `/usages`。
- 蓝球下方默认带一个迷你额度胶囊（`5h 已用% · 月剩%`，可关闭）；离线/取数失败切离线灰，低额度切预警红，Kimi Code 正在跑一轮对话时切专注眯眼（只读访问本机 `127.0.0.1` 会话状态接口，不修改任何 hook 配置）。
- 互动：单击随机播点击动作，双击播双击歪头，0.85 秒内连点三下触发「愤怒渐变」；任务完成会播一次小动作（可在菜单关闭联动）。
- 单实例保护：重复双击快捷方式或 `.vbs` 不会再叠出第二个主立绘窗口；陪伴蓝球的右键菜单可单独隐藏陪伴蓝球而不退出立绘。
- 蓝球动画帧由官方 Rive 资产 `kimi_avatar_web` 离线导出（版权归月之暗面所有，仅限个人非商业使用）。

