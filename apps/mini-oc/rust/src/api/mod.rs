//! frb 入口模块：暴露给 Dart 的函数与类型。
//!
//! 只有本命名空间内的 pub 项生成 Dart 绑定（flutter_rust_bridge.yaml 限定 crate::api）。
//! 注意：frb 2.11 不展开 pub use 的函数——包装函数直接定义于此。

pub use crate::account::DeviceBrief;
pub use crate::config::{ClientConfig, StoredUser};
pub use crate::logbuf::LogLine;
pub use crate::supervisor::ServiceState;

use crate::supervisor::{SupConfig, Supervisor};
use mini_oc_core::ocapi::{OcApi, OcClient};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// 登录（见 account::login）。
pub async fn login(server_url: String, key: String) -> Result<crate::account::AccountInfo, String> {
    crate::account::login(&server_url, &key).await
}

/// 绑定设备（见 account::bind_device）。
pub async fn bind_device(device_name: String, pctype: String, os: String) -> Result<(), String> {
    crate::account::bind_device(&device_name, &pctype, &os).await
}

/// 登出（见 account::logout）。
pub fn logout() -> Result<(), String> {
    crate::account::logout()
}

/// 生效服务器地址：config.json 的 server_url → 默认 https://oc.isoops.com。
#[flutter_rust_bridge::frb(sync)]
pub fn server_url_effective() -> String {
    let v = crate::config::load_config().server_url;
    if v.trim().is_empty() {
        crate::config::DEFAULT_SERVER_URL.to_string()
    } else {
        v
    }
}

/// 读本地配置（同步：本地文件操作）。
#[flutter_rust_bridge::frb(sync)]
pub fn load_config() -> ClientConfig {
    crate::config::load_config()
}

/// 写本地配置。
pub fn save_config(cfg: ClientConfig) -> Result<(), String> {
    crate::config::save_config(&cfg)
}

/// 桥接链路自检（同步）。
#[flutter_rust_bridge::frb(sync)]
pub fn ping() -> String {
    "pong".into()
}

pub mod simple;

// ---------------------------------------------------------------------------
// 端口占用处理（I10）
// ---------------------------------------------------------------------------

/// 端口占用错误前缀（Dart 侧判定弹框用；与 Rust 常量同值，frb 不透传 const）。
#[flutter_rust_bridge::frb(sync)]
pub fn port_err_prefix() -> String {
    crate::portkill::PORT_ERR_PREFIX.to_string()
}

/// 查询端口占用进程（无占用返回 null）。
#[flutter_rust_bridge::frb(sync)]
pub fn query_port_occupant(port: u16) -> Option<crate::portkill::PortOccupant> {
    crate::portkill::port_occupant(port)
}

/// 杀掉端口占用者并等待端口释放（详见 portkill 模块文档）。
pub async fn kill_port_occupant(port: u16) -> Result<(), String> {
    // lsof/ps/杀进程 + 端口轮询均为阻塞调用，放 blocking 线程池防卡 frb runtime
    tokio::task::spawn_blocking(move || crate::portkill::kill_port(port))
        .await
        .map_err(|e| format!("kill_port 任务失败: {e}"))?
}

// ---------------------------------------------------------------------------
// 服务编排（全局单例）
// ---------------------------------------------------------------------------

/// 真实 opencode 命令构造：OPENCODE_SERVER_PASSWORD=<user.key> env 注入（不进命令行）。
fn real_serve_command() -> Box<dyn Fn(u16) -> std::process::Command + Send + Sync> {
    Box::new(|port: u16| {
        let mut cmd = std::process::Command::new(resolve_opencode_bin());
        cmd.arg("serve").arg("--port").arg(port.to_string());
        if let Some(user) = crate::config::load_config().user {
            cmd.env("OPENCODE_SERVER_PASSWORD", user.key);
        }
        cmd
    })
}

/// opencode 二进制定位：OPENCODE_BIN env → config.opencode_bin → PATH（绝对路径）→
/// 常见安装位 → 裸名兜底。
///
/// Windows 特判：默认名 `opencode` 在 Windows 上通常是 npm 生成的
/// `opencode.cmd`/`opencode`（shell 脚本）而非可执行文件，`Command::new("opencode")`
/// 不做 PATHEXT 扩展会 `NotFound`。故默认回退时优先探测 `opencode.cmd`，其次
/// `opencode.exe`，都无则退回 `opencode`（交由上层 spawn 报明确错误）。
///
/// GUI 启动（I21）：macOS 从 Finder/`open` 启动的 .app 只继承 launchd 最小 PATH
/// （`/usr/bin:/bin:/usr/sbin:/sbin`），不含 npm 全局目录等用户级 bin——裸名回退
/// 会 NotFound（报「启动失败（检查二进制路径）」）。故 PATH 探测命中时返回
/// **绝对路径**（跨 PATH 环境仍可 spawn），PATH 之外再探测常见安装位（npm
/// 全局 prefix、opencode 官方目录、Homebrew 等）。
pub fn resolve_opencode_bin() -> String {
    if let Ok(p) = std::env::var("OPENCODE_BIN") {
        if !p.is_empty() {
            return p;
        }
    }
    if let Some(p) = crate::config::load_config().opencode_bin {
        if !p.is_empty() {
            return p;
        }
    }
    // PATH 探测（Windows 带扩展名特判）→ 返回绝对路径
    if let Some(found) = which_opencode_in_path() {
        return found.to_string_lossy().to_string();
    }
    // 常见安装位（GUI 最小 PATH 场景的主命中路径）
    if let Some(found) = probe_common_install_dirs() {
        return found.to_string_lossy().to_string();
    }
    default_opencode_bin()
}

/// 在 PATH 上探测 opencode（Windows 优先 `.cmd`/`.exe`），返回绝对路径。
fn which_opencode_in_path() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "windows")]
    {
        for name in ["opencode.cmd", "opencode.exe", "opencode"] {
            if let Some(found) = which_in_path(name) {
                return Some(found);
            }
        }
        None
    }
    #[cfg(not(target_os = "windows"))]
    {
        which_in_path("opencode")
    }
}

/// 探测常见安装位（PATH 之外的用户级 bin 目录），返回存在的 opencode 绝对路径。
///
/// 覆盖 opencode 的主流安装方式：
/// - `~/.npm-global/bin`：npm 自定义 prefix（`~/.npmrc` 的 `prefix=…`）
/// - `~/.opencode/bin`：opencode 官方安装脚本（curl … | sh）
/// - `~/.local/bin`：手动/通用用户级安装
/// - `~/.bun/bin`：bun 全局安装
/// - `/opt/homebrew/bin` / `/usr/local/bin`：Homebrew（Apple Silicon / Intel）
///
/// 仅内部与测试使用（PathBuf 返回类型无需暴露给 Dart）。
#[flutter_rust_bridge::frb(ignore)]
pub fn probe_common_install_dirs() -> Option<std::path::PathBuf> {
    let name = if cfg!(target_os = "windows") {
        "opencode.exe"
    } else {
        "opencode"
    };
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from);
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Some(h) = &home {
        candidates.push(h.join(".npm-global/bin"));
        candidates.push(h.join(".opencode/bin"));
        candidates.push(h.join(".local/bin"));
        candidates.push(h.join(".bun/bin"));
        // Windows npm 默认全局 prefix
        candidates.push(h.join("AppData/Roaming/npm"));
    }
    candidates.push(std::path::PathBuf::from("/opt/homebrew/bin"));
    candidates.push(std::path::PathBuf::from("/usr/local/bin"));
    candidates
        .into_iter()
        .map(|d| d.join(name))
        .find(|full| full.is_file())
}

/// 默认 opencode 二进制名（Windows 探测 .cmd/.exe；其余平台 `opencode`）。
pub(crate) fn default_opencode_bin() -> String {
    #[cfg(target_os = "windows")]
    {
        // npm 安装的 opencode 在 Windows 上落为 opencode.cmd（或 .exe）；Rust 的
        // Command::new 不会自动补扩展名，须显式探测可执行的那一个。
        if which_in_path("opencode.cmd").is_some() {
            return "opencode.cmd".into();
        }
        if which_in_path("opencode.exe").is_some() {
            return "opencode.exe".into();
        }
    }
    "opencode".into()
}

/// 在 PATH 上探测某可执行名，返回绝对路径（找不到返回 None）。
fn which_in_path(name: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|full| full.is_file())
}

/// 真实探针：GET /api/info（basic opencode:<key>）。
fn real_probe() -> Box<dyn Fn(u16) -> crate::supervisor::ProbeFuture + Send + Sync> {
    Box::new(|port: u16| {
        let key = crate::config::load_config()
            .user
            .map(|u| u.key)
            .unwrap_or_default();
        Box::pin(async move {
            let client = OcClient::new(&format!("http://127.0.0.1:{port}"), &key);
            client
                .info()
                .await
                .map(|i| i.version)
                .map_err(|e| e.to_string())
        })
    })
}

/// 真实 rathole 命令：rathole <config.toml>。
fn real_rathole_command() -> Box<dyn Fn(&std::path::Path) -> std::process::Command + Send + Sync> {
    Box::new(|toml_path: &std::path::Path| {
        let bin = crate::rathole::resolve_rathole_bin()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| "rathole".into());
        let mut cmd = std::process::Command::new(bin);
        cmd.arg(toml_path);
        cmd
    })
}

fn global_supervisor() -> &'static Supervisor {
    static SUP: OnceLock<Supervisor> = OnceLock::new();
    SUP.get_or_init(|| {
        let sup = Supervisor::new(SupConfig {
            serve_command: real_serve_command(),
            rathole_command: real_rathole_command(),
            probe: real_probe(),
        });
        // 后台监督 + 日志节流循环
        // （I9：跑共享 runtime——本函数可能在无 tokio 上下文的线程被调起）
        crate::runtime::spawn_on_runtime(async move {
            // run_monitor 需要持有同一实例——通过再次 get（OnceLock 已初始化）
            if let Some(s) = SUP.get() {
                s.run_monitor().await;
            }
        });
        crate::runtime::spawn_on_runtime(async move {
            crate::logbuf::flush_loop().await;
        });
        sup
    })
}

/// 当前应使用的端口：绑定设备（云服务场景以清单为准）→ 本地偏好。
fn effective_port() -> Result<u16, String> {
    let cfg = crate::config::load_config();
    Ok(cfg.port)
}

/// 绑定设备的清单条目（从服务器刷新后返回）。
async fn bound_device_brief() -> Result<Option<DeviceBrief>, String> {
    let cfg = crate::config::load_config();
    let Some(user) = cfg.user else {
        return Err("未登录".into());
    };
    let Some(bound) = cfg.bound_device else {
        return Ok(None);
    };
    let info = crate::account::login(&cfg.server_url, &user.key).await?;
    // 自动登录冷启动挂点：清单拉取成功 → 静默上报一次（幂等，服务端重复无害）
    crate::runtime::spawn_on_runtime(async move {
        let out = crate::api::report_registration().await;
        if !out.ok {
            tracing::warn!("设备上报未成功（不影响云服务）: {:?}", out.error);
        }
    });
    Ok(info.devices.into_iter().find(|d| d.name == bound))
}

// ---------------------------------------------------------------------------
// 设备上报注册
// ---------------------------------------------------------------------------

/// 上报结果（永不 panic：失败时 ok=false，错误装进 error 字段）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportOutcome {
    pub ok: bool,
    /// approved | pending；失败为空串
    pub status: String,
    /// 服务端确认的设备 ID；失败为空串
    pub device_id: String,
    pub enabled: bool,
    /// 批准设备是否已自动完成绑定（approved + enabled + 绑定请求成功）
    pub bound: bool,
    pub error: Option<String>,
}

/// 上报端口：绑定设备场景以清单端口为准不可得 → 退本地偏好（与 effective_port 一致）。
fn report_port() -> u16 {
    effective_port().unwrap_or(crate::config::ClientConfig::default().port)
}

/// 上报本机设备信息到 /api/device-register（幂等，重复调用无害）。
///
/// - 地址取 `server_url_effective()`（config.json 的 server_url，空则默认值）
/// - 响应 deviceId 与 config 不同 → 原子写回 config.json
/// - approved + enabled → 自动绑定：拉清单找到本机设备 → device-bind →
///   本地 bound_device 写盘（管理员批准即信任，免去重新登录选择）
/// - 永不 panic：所有错误装进 `ReportOutcome.error`，调用方静默降级
pub async fn report_registration() -> ReportOutcome {
    let inner = async {
        let cfg = crate::config::load_config();
        let user = cfg.user.as_ref().ok_or("未登录：无法上报设备")?;
        let server = server_url_effective();
        let os = std::env::consts::OS.to_string();
        let body = crate::account::RegisterBody {
            key: user.key.clone(),
            device_id: cfg.device_id.clone().unwrap_or_default(),
            desc: String::new(),
            port: report_port(),
            pctype: os.clone(),
            device_name: whoami::devicename(),
            os,
        };
        crate::account::register_device(&server, &body).await
    };
    match inner.await {
        Ok(result) => {
            // 响应 deviceId 与 config 不同 → 写回（save_config 本身是原子替换；空 deviceId 视为异常响应不写）
            let mut cfg = crate::config::load_config();
            if !result.device_id.is_empty()
                && cfg.device_id.as_deref() != Some(result.device_id.as_str())
            {
                cfg.device_id = Some(result.device_id.clone());
                if let Err(e) = crate::config::save_config(&cfg) {
                    tracing::warn!("device_id 写回配置失败: {e}");
                }
            }
            // 批准 + 启用 → 自动绑定（幂等：已绑定设备重复 bind 无害）
            let bound = if result.status == "approved" && result.enabled {
                auto_bind_approved_device(&result.device_id).await.unwrap_or_else(|e| {
                    tracing::warn!("批准后自动绑定未成功（不影响上报）: {e}");
                    false
                })
            } else {
                false
            };
            ReportOutcome {
                ok: true,
                status: result.status,
                device_id: result.device_id,
                enabled: result.enabled,
                bound,
                error: None,
            }
        }
        Err(e) => {
            tracing::warn!("设备上报失败（静默降级）: {e}");
            ReportOutcome {
                ok: false,
                status: String::new(),
                device_id: String::new(),
                enabled: false,
                bound: false,
                error: Some(e),
            }
        }
    }
}

/// 只读上报状态查询（I12：设置页进入时调用，无副作用）。
///
/// 与 [`report_registration`] 的区别：不 POST device-register、不写 config、
/// 不触发自动绑定——仅拉清单判断本机设备当前状态，供 UI 恢复真实上报态
/// （App 重启后内存态丢失，不能显示「尚未上报」）。
///
/// 匹配顺序：config.device_id → 本机 device_name+pctype。
/// 清单未命中 → status="pending"（服务端不下发 pending 明细，无法区分
/// 「待审核」与「未上报」）；网络失败 → ok=false。
pub async fn query_registration() -> ReportOutcome {
    let inner = async {
        let cfg = crate::config::load_config();
        let user = cfg.user.clone().ok_or("未登录")?;
        let server = server_url_effective();
        let devices = fetch_devices(&server, &user.key).await?;
        let host = whoami::devicename();
        let os = std::env::consts::OS.to_string();
        let hit = devices.iter().find(|d| {
            !cfg.device_id.as_deref().unwrap_or("").is_empty()
                && d.device_id == cfg.device_id.as_deref().unwrap_or("")
        }).or_else(|| {
            devices.iter().find(|d| d.device_name == host && d.pctype == os)
        });
        Ok::<_, String>((hit.cloned(), cfg.device_id.clone().unwrap_or_default()))
    };
    match inner.await {
        Ok((Some(dev), known_id)) => ReportOutcome {
            ok: true,
            status: "approved".into(),
            device_id: if dev.device_id.is_empty() {
                known_id
            } else {
                dev.device_id.clone()
            },
            enabled: dev.enabled,
            bound: dev.bound,
            error: None,
        },
        Ok((None, _)) => ReportOutcome {
            ok: true,
            status: "pending".into(),
            device_id: String::new(),
            enabled: false,
            bound: false,
            error: None,
        },
        Err(e) => {
            tracing::warn!("上报状态查询失败: {e}");
            ReportOutcome {
                ok: false,
                status: String::new(),
                device_id: String::new(),
                enabled: false,
                bound: false,
                error: Some(e),
            }
        }
    }
}

/// 拉属主设备清单（GET-语义的 user/info，无副作用：不写配置、不触发上报）。
pub(crate) async fn fetch_devices(server_url: &str, key: &str) -> Result<Vec<crate::account::DeviceBrief>, String> {
    let resp = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| format!("http client: {e}"))?
        .post(format!("{}/api/user/info", server_url.trim_end_matches('/')))
        .json(&serde_json::json!({"key": key}))
        .send()
        .await
        .map_err(|e| format!("网络错误：无法连接服务器（{e}）"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        return Err(format!("拉取清单失败（HTTP {status}）"));
    }
    let info: crate::account::AccountInfo = resp
        .json()
        .await
        .map_err(|e| format!("响应解析失败: {e}"))?;
    Ok(info.devices)
}

/// 批准后自动绑定：拉属主清单 → 找到本机（device_name+pctype 匹配）→
/// device-bind 写服务端 bound=true + 本地 bound_device 持久化。
///
/// 失败返回 Err（调用方仅告警，不影响上报结果）。
async fn auto_bind_approved_device(_device_id: &str) -> Result<bool, String> {
    let cfg = crate::config::load_config();
    // 已绑定 → 无需重复（幂等出口）
    if cfg.bound_device.is_some() {
        return Ok(true);
    }
    let user = cfg.user.clone().ok_or("未登录")?;
    // 拉最新清单（无副作用版本）
    let devices = fetch_devices(&cfg.server_url, &user.key).await?;
    // DeviceBrief 无 device_id 字段 → 按 device_name（whoami 主机名）+ pctype 匹配
    let host = whoami::devicename();
    let pctype = std::env::consts::OS.to_string();
    let device = devices
        .into_iter()
        .find(|d| d.device_name == host && d.pctype == pctype)
        .ok_or("清单中未找到本机设备（可能尚未批准或已停用）")?;
    // 服务端核验 + 双端持久化
    let os = pctype.clone();
    crate::account::bind_device(&device.name, &pctype, &os).await?;
    tracing::info!("批准设备已自动绑定：{}", device.name);
    Ok(true)
}

/// 启动本地服务。
pub async fn start_local() -> Result<(), String> {
    crate::logbuf::push_log("system", "info", "启动本地服务…");
    let port = effective_port()?;
    global_supervisor().start_local(port).await
}

/// 停止本地服务（保留隧道）：LocalOnly → Off；Cloud → TunnelOnly（I20）。
pub async fn stop_local() -> Result<(), String> {
    crate::logbuf::push_log("system", "info", "停止本地服务…");
    global_supervisor().stop_serve().await
}

/// 生成 rathole toml（绑定设备清单 → 单 service）。
/// 返回 (设备端口, toml 路径)；隧道/全部启动共用。
async fn prepare_rathole() -> Result<(u16, std::path::PathBuf), String> {
    let Some(device) = bound_device_brief().await? else {
        return Err("尚未绑定设备：请先在登录后选择要绑定的设备".into());
    };
    // 前置检查（I17）：rathole 二进制不存在 → 可行动的明确错误
    // （否则 spawn ENOENT 只报泛化的「rathole 启动失败: No such file」）
    if crate::rathole::resolve_rathole_bin().is_none() {
        return Err(
            "未找到 rathole 客户端：请通过 RATHOLE_BIN 指定路径，或将 rathole 安装到 PATH".into(),
        );
    }
    let cfg = crate::config::load_config();
    let user = cfg.user.ok_or("未登录")?;
    let toml = crate::rathole::rathole_toml(&device, &user.key)?;
    let toml_dir = rathole_settings_dir()?;
    std::fs::create_dir_all(&toml_dir).map_err(|e| format!("创建 rathole 目录失败: {e}"))?;
    let toml_path = toml_dir.join("global.toml");
    crate::rathole::write_settings_toml(&toml_path, &toml)?;
    Ok((device.port, toml_path))
}

/// 仅启动隧道（I20）：只起 rathole，不启动 serve（需已登录并绑定设备）。
pub async fn start_tunnel() -> Result<(), String> {
    crate::logbuf::push_log("system", "info", "启动隧道（仅 rathole）…");
    let (_port, toml_path) = prepare_rathole().await?;
    global_supervisor().start_tunnel(&toml_path).await
}

/// 停止隧道（保留本地服务）：Cloud → LocalOnly；TunnelOnly → Off（I20）。
pub async fn stop_tunnel() -> Result<(), String> {
    crate::logbuf::push_log("system", "info", "停止隧道…");
    global_supervisor().stop_tunnel().await
}

/// 启动全部（I20，原「云服务」语义）：隧道 + 本地服务（端口以清单为准，
/// 同端口 serve 复用；已跑隧道复用）。
pub async fn start_all() -> Result<(), String> {
    let (port, toml_path) = prepare_rathole().await?;
    crate::logbuf::push_log(
        "system",
        "info",
        &format!("启动全部（本地服务 + 隧道，端口 {port}）…"),
    );
    global_supervisor().start_all(port, &toml_path).await
}

fn rathole_settings_dir() -> Result<std::path::PathBuf, String> {
    Ok(crate::config::config_path()
        .parent()
        .map(|p| p.join("rathole/settings"))
        .unwrap_or_else(|| "rathole/settings".into()))
}

/// 停止全部服务。
pub async fn stop_all() -> Result<(), String> {
    global_supervisor().stop_all().await
}

/// 更新 opencode v2 到最新版本。
///
/// 调用 `opencode upgrade`，将子进程 stdout/stderr 逐行打印到日志缓冲
/// （source = "opencode"，日志页「opencode」过滤可见）。返回更新结果的最后
/// 一行输出（含版本号等）。
///
/// 说明：
/// - 更新为网络 + 磁盘 IO 阻塞操作，放到 blocking 线程池执行，避免卡 frb runtime。
/// - 直接调用真正的 `opencode.exe`（绕过 npm 的 .cmd/shell 包装脚本，否则
///   spawn 会弹出 cmd/bash 窗口且输出无法经管道捕获）。
/// - Windows 设置 `CREATE_NO_WINDOW`，避免弹出命令行黑窗。
pub async fn update_opencode() -> Result<String, String> {
    use std::io::BufRead;

    crate::logbuf::push_log("opencode", "info", "开始更新 opencode v2…");
    let bin = resolve_opencode_binary();

    let output = tokio::task::spawn_blocking(move || {
        let mut cmd = std::process::Command::new(bin);
        cmd.arg("upgrade").arg("--print-logs");
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("启动 opencode upgrade 失败（检查二进制路径）: {e}"))?;

        // stdout / stderr 各起一个线程逐行读，实时写入日志缓冲。
        let out = child.stdout.take();
        let err = child.stderr.take();

        let mut last_line = String::new();
        if let Some(o) = out {
            let reader = std::io::BufReader::new(o);
            for line in reader.lines().map_while(Result::ok) {
                let clean = strip_ansi(&line);
                let trimmed = clean.trim();
                if !trimmed.is_empty() {
                    last_line = clean.clone();
                }
                crate::logbuf::push_log("opencode", "info", &clean);
            }
        }
        if let Some(e) = err {
            let reader = std::io::BufReader::new(e);
            for line in reader.lines().map_while(Result::ok) {
                let clean = strip_ansi(&line);
                let trimmed = clean.trim();
                if !trimmed.is_empty() {
                    last_line = clean.clone();
                }
                crate::logbuf::push_log("opencode", "warn", &clean);
            }
        }

        let status = child
            .wait()
            .map_err(|e| format!("等待 opencode upgrade 结束失败: {e}"))?;
        Ok::<_, String>((status, last_line))
    })
    .await
    .map_err(|e| format!("更新任务失败: {e}"))??;

    let (status, last_line) = output;
    if status.success() {
        // 识别「已是最新版本，跳过」的情况，避免误导为「已更新到新版本」。
        let skipped = last_line.to_lowercase().contains("already installed")
            || last_line.to_lowercase().contains("skipped");
        if skipped {
            crate::logbuf::push_log("opencode", "info", "opencode 已是最新版本，无需更新");
            Ok("已是最新版本".to_string())
        } else {
            crate::logbuf::push_log("opencode", "info", "opencode v2 更新完成");
            Ok(last_line)
        }
    } else {
        let msg = format!("opencode upgrade 退出码 {}", status.code().unwrap_or(-1));
        crate::logbuf::push_log("opencode", "error", &msg);
        Err(msg)
    }
}

/// 定位真正可执行的 opencode 二进制（用于更新等需直接 spawn 的场景）。
///
/// 与 [`resolve_opencode_bin`] 的区别：后者在 Windows 上优先返回 npm 生成的
/// `opencode.cmd`（shell 脚本），`Command::new` 直接 spawn 会弹黑窗且输出不可
/// 靠捕获。这里在 Windows 上探测并返回真实的 `.exe`（npm 包装脚本的同目录
/// `node_modules/@opencode/cli/bin/opencode.exe`，或 PATH 上的 `opencode.exe`）。
fn resolve_opencode_binary() -> String {
    #[cfg(target_os = "windows")]
    {
        // 1) OPENCODE_BIN env / config.opencode_bin 指定了 .exe 路径 → 直接用
        let configured = resolve_opencode_bin();
        if configured.to_ascii_lowercase().ends_with(".exe") {
            return configured;
        }
        // 2) 探测真正的 opencode.exe：
        //    a. 若 configured 是 .cmd/.bat，尝试其同目录 node_modules 下的真实 exe；
        //    b. PATH 上直接找 opencode.exe。
        if let Some(exe) = real_opencode_exe_near(&configured) {
            return exe;
        }
        if let Some(exe) = which_opencode_exe_in_path() {
            return exe;
        }
        // 3) 兜底：退回 configured（交由 spawn 报明确错误）
        return configured;
    }
    #[cfg(not(target_os = "windows"))]
    {
        resolve_opencode_bin()
    }
}

#[cfg(target_os = "windows")]
fn real_opencode_exe_near(configured: &str) -> Option<String> {
    // npm 生成的 opencode.cmd 位于 <prefix>/opencode.cmd，真实可执行文件在
    // <prefix>/node_modules/@opencode/cli/bin/opencode.exe。
    let p = std::path::Path::new(configured);
    let dir = p.parent()?;
    let candidate = dir.join("node_modules/@opencode/cli/bin/opencode.exe");
    if candidate.is_file() {
        return Some(candidate.to_string_lossy().to_string());
    }
    // 若 configured 本身就是带路径的脚本（如 D:\...\opencode.cmd），尝试去掉扩展名
    // 看同目录是否有同名 .exe。
    if let Some(stem) = p.file_stem() {
        let same_dir_exe = dir.join(format!("{}.exe", stem.to_string_lossy()));
        if same_dir_exe.is_file() {
            return Some(same_dir_exe.to_string_lossy().to_string());
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn which_opencode_exe_in_path() -> Option<String> {
    std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p)
            .map(|dir| dir.join("opencode.exe"))
            .find(|full| full.is_file())
            .map(|full| full.to_string_lossy().to_string())
    })
}

/// 剥离 ANSI 转义序列（颜色码 / 光标控制）。
///
/// opencode 输出带颜色的 TUI 进度（如 `\x1b[90mT\x1b[39m`、`\x1b[34m•\x1b[39m`），
/// 直接写入日志会留下 `[90m`/`[34m` 等乱码。这里按 CSI 序列（`ESC [` 开头，以
/// 终结字节 0x40–0x7E 结束）与 8 位 SGR 逐一剥离，保留纯文本。
fn strip_ansi(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        // ESC（0x1B）后的控制序列
        if b == 0x1B {
            // CSI：ESC [ ... 终结字节 0x40–0x7E
            if i + 1 < bytes.len() && bytes[i + 1] == b'[' {
                let mut j = i + 2;
                while j < bytes.len() {
                    let c = bytes[j];
                    if (0x40..=0x7E).contains(&c) {
                        j += 1;
                        break;
                    }
                    j += 1;
                }
                i = j;
                continue;
            }
            // 其它 ESC 序列（如 ESC ] OSC）：跳过 ESC + 下一个字节
            i += 1;
            if i < bytes.len() {
                i += 1;
            }
            continue;
        }
        // 非控制字符：按 UTF-8 边界追加
        if b < 0x80 {
            out.push(b as char);
            i += 1;
        } else {
            // 多字节 UTF-8：整字符拷贝（ANSI 序列均为 ASCII，不影响中文）
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i] & 0xC0) == 0x80 {
                i += 1;
            }
            if let Ok(s) = std::str::from_utf8(&bytes[start..i]) {
                out.push_str(s);
            }
        }
    }
    out
}

/// 服务状态快照。
pub fn service_state() -> ServiceState {
    global_supervisor().state()
}

/// 项目摘要（frb）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectSummary {
    pub id: String,
    pub name: String,
    pub path: String,
    pub vcs: Option<String>,
}

/// 会话摘要（frb）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    pub title: Option<String>,
    pub directory: String,
    pub updated_ms: i64,
}

/// 本地 serve 是否在运行（查询前置检查）。
fn require_serve() -> Result<u16, String> {
    let st = global_supervisor().state();
    if st.mode == crate::supervisor::ServiceMode::Off {
        return Err("服务未启动：请先启动本地或云服务".into());
    }
    Ok(st.port)
}

/// 内部：按端口查询项目（可测试注入）。
pub async fn list_projects_at(port: u16, key: &str) -> Result<Vec<ProjectSummary>, String> {
    let client = OcClient::new(&format!("http://127.0.0.1:{port}"), key);
    let projects = client.projects().await.map_err(|e| e.to_string())?;
    Ok(projects
        .into_iter()
        .map(|p| ProjectSummary {
            name: p.name.clone().unwrap_or_else(|| {
                p.canonical
                    .rsplit('/')
                    .next()
                    .unwrap_or(&p.canonical)
                    .to_string()
            }),
            id: p.id,
            path: p.canonical,
            vcs: p.vcs,
        })
        .collect())
}

/// 项目列表（连本地 serve）。
pub async fn list_projects() -> Result<Vec<ProjectSummary>, String> {
    let port = require_serve()?;
    let key = current_key()?;
    list_projects_at(port, &key).await
}

/// 内部：按端口查询会话。
pub async fn list_sessions_at(
    port: u16,
    key: &str,
    directory: Option<String>,
) -> Result<Vec<SessionSummary>, String> {
    let client = OcClient::new(&format!("http://127.0.0.1:{port}"), key);
    let sessions = client
        .sessions(directory.as_deref())
        .await
        .map_err(|e| e.to_string())?;
    Ok(sessions
        .into_iter()
        .map(|s| SessionSummary {
            id: s.id,
            title: s.title,
            directory: s.directory,
            updated_ms: s.time.updated,
        })
        .collect())
}

/// 会话列表（连本地 serve，可按目录过滤）。
pub async fn list_sessions(directory: Option<String>) -> Result<Vec<SessionSummary>, String> {
    let port = require_serve()?;
    let key = current_key()?;
    list_sessions_at(port, &key, directory).await
}

fn current_key() -> Result<String, String> {
    crate::config::load_config()
        .user
        .map(|u| u.key)
        .ok_or_else(|| "未登录".into())
}

/// 在系统终端新窗口打开（凭据零泄露：见 term_spawn 模块文档）。
pub fn open_in_terminal(directory: String, session_id: Option<String>) -> Result<(), String> {
    let port = require_serve()?;
    let key = current_key()?;
    crate::logbuf::push_log(
        "system",
        "info",
        &format!("打开终端：{directory}（会话 {:?}）", session_id),
    );
    crate::term_spawn::open_in_terminal(
        &resolve_opencode_bin(),
        &format!("http://127.0.0.1:{port}"),
        &directory,
        session_id.as_deref(),
        &key,
    )
}

use crate::frb_generated::StreamSink;

/// 日志订阅（frb StreamSink 标准流模式）。
///
/// 本函数以 wrap_normal 模式在 frb 线程池的普通线程上执行（无 tokio 上下文），
/// 桥接循环必须走共享 runtime（I9）。
pub fn subscribe_logs(sink: StreamSink<crate::logbuf::LogLine>) -> Result<(), String> {
    let mut rx = crate::logbuf::subscribe_logs_channel();
    crate::runtime::spawn_on_runtime(async move {
        while let Some(line) = rx.recv().await {
            if sink.add(line).is_err() {
                break; // Dart 侧关闭
            }
        }
    });
    Ok(())
}

/// 服务状态流订阅（UI 监听模式切换/崩溃）。
///
/// 同上：wrap_normal 模式 + 共享 runtime（I9）。
pub fn subscribe_state(sink: StreamSink<ServiceState>) -> Result<(), String> {
    let mut rx = global_supervisor().subscribe();
    crate::runtime::spawn_on_runtime(async move {
        // 先推当前快照
        if sink.add(global_supervisor().state()).is_ok() {
            while let Some(st) = rx.recv().await {
                if sink.add(st).is_err() {
                    break;
                }
            }
        }
    });
    Ok(())
}

/// 清空日志缓冲（日志页「清空」按钮）：清 Rust 环形缓冲 + 推进序列号。
/// Dart 侧收到本调用后同步清空本地 buffer，两者配合实现「清空当前打印的日志」。
pub fn clear_logs() {
    crate::logbuf::clear_logs();
}

#[cfg(test)]
mod tests {
    use super::strip_ansi;

    #[test]
    fn strip_ansi_removes_color_codes() {
        // 真实 opencode 输出样例：\x1b[90mT\x1b[39m 等 SGR 颜色码
        let input = "\u{1b}[90mT\u{1b}[39m  Upgrade";
        assert_eq!(strip_ansi(input), "T  Upgrade");
    }

    #[test]
    fn strip_ansi_removes_multiple_codes_preserving_text() {
        let input = "\u{1b}[34m•\u{1b}[39m  Using method: npm";
        assert_eq!(strip_ansi(input), "•  Using method: npm");
    }

    #[test]
    fn strip_ansi_preserves_cjk() {
        let input = "\u{1b}[33m!\u{1b}[39m  开始更新 opencode v2…";
        assert_eq!(strip_ansi(input), "!  开始更新 opencode v2…");
    }

    #[test]
    fn strip_ansi_plain_text_unchanged() {
        assert_eq!(strip_ansi("opencode v2 更新完成"), "opencode v2 更新完成");
    }

    #[test]
    fn strip_ansi_empty_returns_empty() {
        assert_eq!(strip_ansi(""), "");
    }
}
