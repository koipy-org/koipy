//! Sub-Store 部署：安装 bun、下载 sub-store.bundle.js、生成 sub-store.json、启动后端。
//!
//! 移植自 `utils/tools/substore_deploy.py`。资源目录里随仓库带的
//! `resources/sub-store.bundle.js` 就是本工具管理的目标文件（同源同路径），
//! 默认 `--force=false` 时直接复用现成文件，不会重复下载。

use std::fs;
use std::io::Write as IoWrite;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::Command as ProcCommand;
use std::time::Duration;

use clap::Args;
use serde_json::{Value, json};

use crate::util;

pub const SUB_STORE_BUNDLE_URL: &str =
    "https://github.com/sub-store-org/Sub-Store/releases/latest/download/sub-store.bundle.js";
pub const BUN_RELEASE_URL: &str = "https://github.com/oven-sh/bun/releases/latest/download/{}";

/// 下载体积上限：bun ~100 MB、bundle ~3 MB，给足余量。
pub const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Args)]
pub struct SubstoreArgs {
    /// resources 目录路径，默认 ./resources。
    #[arg(long, default_value = "resources")]
    resources_dir: PathBuf,
    /// 下载代理，例如 socks5://127.0.0.1:1080。
    #[arg(long)]
    proxy: Option<String>,
    /// JS runtime 路径（bun 或 node）。
    #[arg(long)]
    runtime: Option<PathBuf>,
    /// sub-store.bundle.js 路径，默认 resources/sub-store.bundle.js。
    #[arg(long)]
    bundle: Option<PathBuf>,
    /// sub-store.json 输出路径，默认 resources/sub-store.json。
    #[arg(long)]
    config: Option<PathBuf>,
    /// SUB_STORE_BACKEND_API_HOST。
    #[arg(long, default_value = "127.0.0.1")]
    backend_host: String,
    /// SUB_STORE_BACKEND_API_PORT。
    #[arg(long, default_value_t = 3000)]
    backend_port: u16,
    /// 下载并安装 bun 到 resources。
    #[arg(long)]
    install_bun: bool,
    /// 下载 sub-store.bundle.js。
    #[arg(long)]
    download_bundle: bool,
    /// 生成 sub-store.json。
    #[arg(long)]
    write_config: bool,
    /// 启动 Sub-Store 后端进程。
    #[arg(long)]
    start: bool,
    /// 配合 --start 使用，前台等待进程退出。
    #[arg(long)]
    wait: bool,
    /// 强制重新下载 bun/bundle。
    #[arg(long)]
    force: bool,
    /// 允许端口占用时仍尝试启动。
    #[arg(long)]
    allow_port_in_use: bool,
}

pub fn run(args: &SubstoreArgs) -> anyhow::Result<()> {
    let base = util::workspace_root();
    let resources_dir = resolve_path(&args.resources_dir, &base);
    fs::create_dir_all(&resources_dir)?;

    let mut install_bun = args.install_bun;
    let mut download_bundle = args.download_bundle;
    let mut write_config = args.write_config;
    if !install_bun && !download_bundle && !write_config && !args.start {
        install_bun = true;
        download_bundle = true;
        write_config = true;
        println!("[info] no action flags provided, fallback to: --install-bun --download-bundle --write-config");
    }

    let runtime_path = args.runtime.as_ref().map(|p| resolve_path(p, &base));
    let mut bundle_path = match &args.bundle {
        Some(p) => resolve_path(p, &base),
        None => resources_dir.join("sub-store.bundle.js"),
    };
    let config_path = match &args.config {
        Some(p) => resolve_path(p, &base),
        None => resources_dir.join("sub-store.json"),
    };

    let mut runtime_path = runtime_path;
    if install_bun && runtime_path.is_none() {
        runtime_path = Some(init_bun(&resources_dir, args.proxy.as_deref(), args.force)?);
    }

    if download_bundle {
        bundle_path = init_sub_store_bundle(&bundle_path, args.proxy.as_deref(), args.force)?;
    } else if args.start && !bundle_path.is_file() {
        anyhow::bail!(
            "bundle not found, please run with --download-bundle or set --bundle: {}",
            bundle_path.display()
        );
    }

    if write_config {
        write_sub_store_json(&config_path, args.proxy.as_deref())?;
        println!("[config] wrote: {}", config_path.display());
    }

    if args.start {
        let runtime = match &runtime_path {
            Some(p) => p.clone(),
            None => find_existing_bun(&resources_dir).ok_or_else(|| {
                anyhow::anyhow!("runtime is required for --start, set --runtime or run --install-bun first")
            })?,
        };
        let child = start_sub_store(
            &runtime,
            &bundle_path,
            &resources_dir,
            &args.backend_host,
            args.backend_port,
            args.allow_port_in_use,
        )?;
        let mut child = child;
        if args.wait {
            let status = child.wait()?;
            if !status.success() {
                anyhow::bail!("sub-store 进程退出码非零: {status}");
            }
        }
    }
    Ok(())
}

/// 相对路径以 base 为根解析；`~` 展开为用户主目录。对齐原版 resolve_path。
pub fn resolve_path(path: &Path, base: &Path) -> PathBuf {
    let expanded = expand_tilde(path);
    if expanded.is_absolute() {
        expanded
    } else {
        base.join(expanded)
    }
}

fn expand_tilde(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if (text == "~" || text.starts_with("~/") || text.starts_with("~\\"))
        && let Some(home) = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
    {
        if text == "~" {
            return home;
        }
        return home.join(&text[2..]);
    }
    path.to_path_buf()
}

/// 在 resources 目录里找现成的 bun 可执行文件（候选顺序与原版一致）。
pub fn find_existing_bun(resources_dir: &Path) -> Option<PathBuf> {
    let candidates = [
        resources_dir.join("bun.exe"),
        resources_dir.join("bun"),
        resources_dir.join("bun-windows-x64-baseline").join("bun.exe"),
        resources_dir.join("bun-linux-x64-baseline").join("bun"),
    ];
    candidates.into_iter().find(|c| c.is_file())
}

/// 平台 -> (bun 压缩包名, 包内 bun 相对路径)。原版只支持 windows/linux x64。
pub fn bun_archive_for(platform: &str) -> Option<(&'static str, &'static str)> {
    match platform {
        "windows" => Some(("bun-windows-x64-baseline.zip", "bun-windows-x64-baseline/bun.exe")),
        "linux" => Some(("bun-linux-x64-baseline.zip", "bun-linux-x64-baseline/bun")),
        _ => None,
    }
}

/// 生成 sub-store.json（结构与字段顺序对齐原版 write_sub_store_json）。
pub fn write_sub_store_json(config_path: &Path, proxy: Option<&str>) -> anyhow::Result<()> {
    let mut sub = json!({
        "name": "sub",
        "displayName": "",
        "form": "",
        "mergeSources": "",
        "ignoreFailedRemoteSub": false,
        "icon": "",
        "process": [
            {
                "type": "Quick Setting Operator",
                "args": {
                    "useless": "DISABLED",
                    "udp": "DEFAULT",
                    "scert": "DEFAULT",
                    "tfo": "DEFAULT",
                    "vmess aead": "DEFAULT",
                },
            }
        ],
        "source": "remote",
        "url": "http://127.0.0.1:80",
        "content": "",
        "ua": "",
        "tag": [],
        "display-name": "",
    });
    if let Some(p) = proxy {
        sub["proxy"] = Value::String(p.to_string());
    }
    let config_data = json!({ "subs": [sub] });

    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(&config_data)?;
    let mut file = fs::File::create(config_path)?;
    file.write_all(text.as_bytes())?;
    Ok(())
}

/// 下载并安装 bun（已有且未 --force 则复用）。
pub fn init_bun(resources_dir: &Path, proxy: Option<&str>, force: bool) -> anyhow::Result<PathBuf> {
    if let Some(bun_path) = find_existing_bun(resources_dir)
        && !force
    {
        println!("[bun] use existing: {}", bun_path.display());
        return Ok(bun_path);
    }

    let platform = util::platform_name()?;
    let (archive_name, bun_relative) = bun_archive_for(platform)
        .ok_or_else(|| anyhow::anyhow!("unsupported platform for bun auto install: {platform}"))?;
    let archive_path = resources_dir.join(archive_name);

    println!("[bun] downloading: {archive_name}");
    let client = util::http_client(proxy, None)?;
    util::download_to_file(
        &client,
        &BUN_RELEASE_URL.replace("{}", archive_name),
        &archive_path,
        MAX_DOWNLOAD_BYTES,
    )?;
    if !archive_path.is_file() {
        anyhow::bail!("[bun] download failed: {}", archive_path.display());
    }

    println!("[bun] extracting: {}", archive_path.display());
    extract_zip(&archive_path, resources_dir)?;
    let _ = fs::remove_file(&archive_path);

    let mut bun_path = resources_dir.join(bun_relative);
    if !bun_path.is_file() {
        bun_path = find_existing_bun(resources_dir)
            .ok_or_else(|| anyhow::anyhow!("[bun] extraction finished but bun executable not found"))?;
    }
    if !bun_path.is_file() {
        anyhow::bail!("[bun] extraction finished but bun executable not found");
    }

    ensure_executable(&bun_path)?;
    let version = ProcCommand::new(&bun_path)
        .arg("-v")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    println!("[bun] ready: {} (version: {version})", bun_path.display());
    Ok(bun_path)
}

/// 下载 sub-store.bundle.js（已有且未 --force 则复用）。
pub fn init_sub_store_bundle(bundle_path: &Path, proxy: Option<&str>, force: bool) -> anyhow::Result<PathBuf> {
    if let Some(parent) = bundle_path.parent() {
        fs::create_dir_all(parent)?;
    }
    if bundle_path.is_file() && !force {
        println!("[bundle] use existing: {}", bundle_path.display());
        return Ok(bundle_path.to_path_buf());
    }

    println!("[bundle] downloading: {SUB_STORE_BUNDLE_URL}");
    let client = util::http_client(proxy, None)?;
    util::download_to_file(&client, SUB_STORE_BUNDLE_URL, bundle_path, MAX_DOWNLOAD_BYTES)?;
    if !bundle_path.is_file() {
        anyhow::bail!("[bundle] download failed: {}", bundle_path.display());
    }
    println!("[bundle] ready: {}", bundle_path.display());
    Ok(bundle_path.to_path_buf())
}

/// 安全解压 zip：拒绝逃逸路径（zip-slip）。
pub fn extract_zip(archive: &Path, dest: &Path) -> anyhow::Result<()> {
    let file = fs::File::open(archive)?;
    let mut zip = zip::ZipArchive::new(file)?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let Some(rel) = entry.enclosed_name() else {
            anyhow::bail!("zip 内发现不安全路径: {}", entry.name());
        };
        let target = dest.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = fs::File::create(&target)?;
        std::io::copy(&mut entry, &mut out)?;
    }
    Ok(())
}

fn ensure_executable(path: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perm = fs::metadata(path)?.permissions();
        perm.set_mode(perm.mode() | 0o111);
        fs::set_permissions(path, perm)?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// 端口占用探测：对 host 解析出的每个地址尝试 TCP 连接（1s 超时）。
/// 解析失败视为未占用（对齐原版 socket.gaierror -> False）。
pub fn check_port_in_use(host: &str, port: u16) -> bool {
    let addrs = match (host, port).to_socket_addrs() {
        Ok(iter) => iter.collect::<Vec<_>>(),
        Err(_) => return false,
    };
    for addr in addrs {
        if TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_ok() {
            return true;
        }
    }
    false
}

/// 启动 Sub-Store 后端进程；环境变量只在缺失时设置（对齐原版 setdefault）。
pub fn start_sub_store(
    runtime_path: &Path,
    bundle_path: &Path,
    resources_dir: &Path,
    backend_host: &str,
    backend_port: u16,
    allow_port_in_use: bool,
) -> anyhow::Result<std::process::Child> {
    if !runtime_path.is_file() {
        anyhow::bail!("runtime not found: {}", runtime_path.display());
    }
    if !bundle_path.is_file() {
        anyhow::bail!("bundle not found: {}", bundle_path.display());
    }
    if !allow_port_in_use && check_port_in_use(backend_host, backend_port) {
        anyhow::bail!("port already in use: {backend_host}:{backend_port}");
    }

    let mut cmd = ProcCommand::new(runtime_path);
    cmd.arg(bundle_path).current_dir(resources_dir);
    if std::env::var_os("SUB_STORE_BACKEND_API_HOST").is_none() {
        cmd.env("SUB_STORE_BACKEND_API_HOST", backend_host);
    }
    if std::env::var_os("SUB_STORE_BACKEND_API_PORT").is_none() {
        cmd.env("SUB_STORE_BACKEND_API_PORT", backend_port.to_string());
    }
    let process = cmd.spawn()?;
    println!(
        "[sub-store] started pid={} backend=http://{backend_host}:{backend_port}/download/sub",
        process.id()
    );
    Ok(process)
}

#[cfg(test)]
#[allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "koipy_xtask_{}_{}_{}",
            tag,
            std::process::id(),
            chrono::Utc::now().timestamp_millis()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn resolve_path_relative_joins_base() {
        let base = Path::new("/repo");
        assert_eq!(
            resolve_path(Path::new("resources"), base),
            PathBuf::from("/repo/resources")
        );
    }

    #[test]
    fn resolve_path_absolute_untouched() {
        let base = Path::new("/repo");
        #[cfg(windows)]
        let abs = Path::new("C:/tmp/x.js");
        #[cfg(not(windows))]
        let abs = Path::new("/tmp/x.js");
        assert_eq!(resolve_path(abs, base), abs.to_path_buf());
    }

    #[test]
    fn bun_archive_for_known_platforms() {
        let (archive, inner) = bun_archive_for("windows").unwrap();
        assert_eq!(archive, "bun-windows-x64-baseline.zip");
        assert_eq!(inner, "bun-windows-x64-baseline/bun.exe");
        let (archive, inner) = bun_archive_for("linux").unwrap();
        assert_eq!(archive, "bun-linux-x64-baseline.zip");
        assert_eq!(inner, "bun-linux-x64-baseline/bun");
        assert!(bun_archive_for("darwin").is_none());
    }

    #[test]
    fn find_existing_bun_prefers_first_candidate() {
        let dir = temp_dir("bun");
        fs::write(dir.join("bun.exe"), b"stub").unwrap();
        assert_eq!(find_existing_bun(&dir), Some(dir.join("bun.exe")));
        let dir2 = temp_dir("bun2");
        fs::create_dir_all(dir2.join("bun-linux-x64-baseline")).unwrap();
        fs::write(dir2.join("bun-linux-x64-baseline").join("bun"), b"stub").unwrap();
        assert_eq!(
            find_existing_bun(&dir2),
            Some(dir2.join("bun-linux-x64-baseline").join("bun"))
        );
        assert_eq!(find_existing_bun(&temp_dir("bun3")), None);
    }

    #[test]
    fn write_sub_store_json_shape() {
        let dir = temp_dir("cfg");
        let path = dir.join("sub-store.json");
        write_sub_store_json(&path, None).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        let sub = &v["subs"][0];
        assert_eq!(sub["name"], "sub");
        assert_eq!(sub["source"], "remote");
        assert_eq!(sub["url"], "http://127.0.0.1:80");
        assert_eq!(sub["process"][0]["type"], "Quick Setting Operator");
        assert_eq!(sub["process"][0]["args"]["vmess aead"], "DEFAULT");
        assert!(sub.get("proxy").is_none());

        let path2 = dir.join("with_proxy.json");
        write_sub_store_json(&path2, Some("socks5://127.0.0.1:7890")).unwrap();
        let v2: Value = serde_json::from_str(&fs::read_to_string(&path2).unwrap()).unwrap();
        assert_eq!(v2["subs"][0]["proxy"], "socks5://127.0.0.1:7890");
    }

    #[test]
    fn write_sub_store_json_pretty_two_space_indent() {
        let dir = temp_dir("cfgfmt");
        let path = dir.join("sub-store.json");
        write_sub_store_json(&path, None).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        // Python json.dump(indent=2) 的形态
        assert!(text.starts_with("{\n  \"subs\": [\n    {\n      \"name\": \"sub\","));
        assert!(!text.ends_with('\n'));
    }

    #[test]
    fn check_port_in_use_true_on_listener() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(check_port_in_use("127.0.0.1", port));
    }

    #[test]
    fn check_port_in_use_false_on_closed_port() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        assert!(!check_port_in_use("127.0.0.1", port));
    }

    #[test]
    fn check_port_in_use_false_on_unresolvable_host() {
        // 注意不能依赖 DNS 行为（本机存在通配解析），用必然非法的 IP 字面量。
        assert!(!check_port_in_use("256.256.256.256", 1234));
    }
}
