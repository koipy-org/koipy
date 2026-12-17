//! Splits text into emoji runs and locates local image assets.

use std::path::{Path, PathBuf};

/// Emoji sequences recognized by the renderer.
const EMOJI_LIST: &str = include_str!("../export_emoji_list.txt");

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

static EMOJI_TABLE: OnceLock<HashSet<&'static str>> = OnceLock::new();
static EMOJI_MAX_LEN: OnceLock<usize> = OnceLock::new();
static EMOJI_FIRST_CHARS: OnceLock<HashSet<char>> = OnceLock::new();

/// 所有 emoji 表项的首字符集合。
///
/// 分词时若当前字符不可能作为任何 emoji 的开头，就不必再按长度降序尝试
/// 候选；这不改变匹配结果，只是把绝大多数位置从 O(max_len) 降到 O(1)。
fn emoji_first_chars() -> &'static HashSet<char> {
    EMOJI_FIRST_CHARS.get_or_init(|| emoji_table().iter().filter_map(|e| e.chars().next()).collect())
}

fn emoji_table() -> &'static HashSet<&'static str> {
    EMOJI_TABLE.get_or_init(|| EMOJI_LIST.lines().filter(|line| !line.is_empty()).collect())
}

fn emoji_max_len() -> usize {
    *EMOJI_MAX_LEN.get_or_init(|| emoji_table().iter().map(|e| e.chars().count()).max().unwrap_or(0))
}

/// 判定字符串是否是 emoji 表中的一个完整表项。
pub fn is_emoji(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    emoji_table().contains(s)
}

/// Text or emoji segment ready for rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub is_emoji: bool,
    pub content: String,
}

/// Splits a string into text and emoji segments.
pub fn to_nodes(text: &str) -> Vec<Vec<Node>> {
    let max_len = emoji_max_len();
    text.split('\n')
        .map(|line| {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let chars: Vec<char> = line.chars().collect();
            let mut nodes: Vec<Node> = Vec::new();
            // Reuse the buffer across candidate emoji lengths.
            let mut cand = String::with_capacity(max_len * 4);
            let mut i = 0usize;
            while i < chars.len() {
                let mut matched: Option<usize> = None;
                let upper = if emoji_first_chars().contains(&chars[i]) {
                    max_len.min(chars.len() - i)
                } else {
                    0
                };
                for l in (1..=upper).rev() {
                    cand.clear();
                    cand.extend(chars[i..i + l].iter().copied());
                    if is_emoji(&cand) {
                        matched = Some(l);
                        break;
                    }
                }
                match matched {
                    Some(l) => {
                        let content: String = chars[i..i + l].iter().collect();
                        nodes.push(Node {
                            is_emoji: true,
                            content,
                        });
                        i += l;
                    }
                    None => {
                        // 尽量把连续非 emoji 字符合并成一个 text node。
                        let mut j = i + 1;
                        while j < chars.len() {
                            let upper2 = if emoji_first_chars().contains(&chars[j]) {
                                max_len.min(chars.len() - j)
                            } else {
                                0
                            };
                            let mut hit = false;
                            for l in (1..=upper2).rev() {
                                cand.clear();
                                cand.extend(chars[j..j + l].iter().copied());
                                if is_emoji(&cand) {
                                    hit = true;
                                    break;
                                }
                            }
                            if hit {
                                break;
                            }
                            j += 1;
                        }
                        let content: String = chars[i..j].iter().collect();
                        nodes.push(Node {
                            is_emoji: false,
                            content,
                        });
                        i = j;
                    }
                }
            }
            nodes
        })
        .collect()
}

/// Resolves emoji images from a local Twemoji installation.
#[derive(Debug)]
pub struct TwemojiLocalSource {
    assets_dir: PathBuf,
}

/// Variation selector used in emoji sequences.
const VARIATION_SELECTOR: u32 = 0xFE0F;

/// 去 FE0F 的码点元组 → 磁盘文件名。
type AssetIndex = HashMap<Vec<u32>, String>;
/// `asset_index` 的进程级缓存：资源目录 → 索引。
type AssetIndexCache = Mutex<HashMap<PathBuf, Arc<AssetIndex>>>;

impl TwemojiLocalSource {
    pub fn new(resources_dir: impl AsRef<Path>) -> Self {
        Self {
            assets_dir: resources_dir
                .as_ref()
                .join("emoji")
                .join("twemoji")
                .join("assets")
                .join("72x72"),
        }
    }

    /// Indexes available emoji images for lookup.
    fn asset_index(&self) -> Arc<AssetIndex> {
        static CACHE: OnceLock<AssetIndexCache> = OnceLock::new();
        let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        let mut guard = cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(index) = guard.get(&self.assets_dir) {
            return Arc::clone(index);
        }
        let index = Arc::new(build_asset_index(&self.assets_dir));
        if !index.is_empty() {
            guard.insert(self.assets_dir.clone(), Arc::clone(&index));
        }
        index
    }

    /// Resolves a Twemoji asset path for an emoji sequence.
    pub fn get_file_path(&self, emoji: &str) -> Option<PathBuf> {
        if emoji.is_empty() {
            return None;
        }
        let mut code_points: Vec<u32> = emoji.chars().map(|c| c as u32).collect();
        let candidate = |parts: &[u32]| -> PathBuf {
            let joined = parts.iter().map(|c| format!("{c:x}")).collect::<Vec<_>>().join("-");
            self.assets_dir.join(format!("{joined}.png"))
        };

        // 1) 原始码点
        let mut path = candidate(&code_points);
        if path.is_file() {
            return Some(path);
        }
        // 2) 去掉全部 VARIATION_SELECTOR
        let stripped: Vec<u32> = code_points
            .iter()
            .copied()
            .filter(|c| *c != VARIATION_SELECTOR)
            .collect();
        path = candidate(&stripped);
        if path.is_file() {
            return Some(path);
        }
        // 3) 按 asset_index 反查真实文件名
        if let Some(name) = self.asset_index().get(&stripped) {
            return Some(self.assets_dir.join(name));
        }
        // 4) twemoji 有时候没有皮肤色修饰符（Skin Tone Modifiers）
        if code_points.len() > 2 {
            code_points.remove(code_points.len() - 2);
            path = candidate(&code_points);
            if path.is_file() {
                return Some(path);
            }
        }
        // 5) twemoji 有时候没有修饰框（Combining Enclosing Keycap）
        code_points.remove(code_points.len() - 1);
        path = candidate(&code_points);
        if path.is_file() {
            return Some(path);
        }
        None
    }
}

/// 扫描 `72x72` 目录建立索引；目录不可读时返回空表。
fn build_asset_index(assets_dir: &Path) -> AssetIndex {
    let mut index: HashMap<Vec<u32>, String> = HashMap::new();
    let Ok(entries) = std::fs::read_dir(assets_dir) else {
        return index;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(stem) = name.strip_suffix(".png") else {
            continue;
        };
        let mut code_points = Vec::new();
        let mut parsed = true;
        for part in stem.split('-') {
            match u32::from_str_radix(part, 16) {
                Ok(cp) => code_points.push(cp),
                Err(_) => {
                    parsed = false;
                    break;
                }
            }
        }
        if !parsed {
            continue;
        }
        let key: Vec<u32> = code_points.into_iter().filter(|c| *c != VARIATION_SELECTOR).collect();
        index.entry(key).or_insert(name);
    }
    index
}

/// Resolves emoji images from a local OpenMoji installation.
#[derive(Debug)]
pub struct OpenmojiLocalSource {
    assets_dir: PathBuf,
}

impl OpenmojiLocalSource {
    pub fn new(resources_dir: impl AsRef<Path>) -> Self {
        Self {
            assets_dir: resources_dir.as_ref().join("emoji").join("openmoji"),
        }
    }

    /// Resolves an OpenMoji asset path for an emoji sequence.
    pub fn get_file_path(&self, emoji: &str) -> Option<PathBuf> {
        let name = emoji
            .chars()
            .map(|c| format!("{:04X}", c as u32))
            .collect::<Vec<_>>()
            .join("-");
        Some(self.assets_dir.join(format!("{name}.png")))
    }
}

/// Provides emoji images to the text renderer.
#[derive(Debug)]
pub enum EmojiSource {
    Twemoji(TwemojiLocalSource),
    Openmoji(OpenmojiLocalSource),
}

impl EmojiSource {
    /// 配置里的 `image.emoji.source` 名 → 源实例。
    pub fn from_config_name(name: &str, resources_dir: impl AsRef<Path>) -> Self {
        match name {
            "OpenmojiLocalSource" => Self::Openmoji(OpenmojiLocalSource::new(resources_dir)),
            _ => Self::Twemoji(TwemojiLocalSource::new(resources_dir)),
        }
    }

    pub fn get_file_path(&self, emoji: &str) -> Option<PathBuf> {
        match self {
            Self::Twemoji(s) => s.get_file_path(emoji),
            Self::Openmoji(s) => s.get_file_path(emoji),
        }
    }

    /// Returns the name of the active emoji provider.
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Twemoji(_) => "TwemojiLocalSource",
            Self::Openmoji(_) => "OpenmojiLocalSource",
        }
    }
}

/// Download location for the Twemoji archive.
pub const TWEMOJI_DOWNLOAD_URL: &str = "https://github.com/twitter/twemoji/archive/refs/tags/v14.0.2.zip";

const TWEMOJI_ARCHIVES: [&str; 3] = ["twemoji.zip", "twemoji-14.0.2.zip", "v14.0.2.zip"];
const MIN_TWEMOJI_ASSETS: usize = 3600;
const TWEMOJI_MAX_ATTEMPTS: u8 = 3;
const TWEMOJI_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
const TWEMOJI_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);
const REQUIRED_TWEMOJI_ASSETS: [&str; 4] = ["1f600.png", "2705.png", "274c.png", "26a0.png"];

fn twemoji_is_complete(emoji_dir: &Path) -> bool {
    let assets = emoji_dir.join("twemoji/assets/72x72");
    let has_required = REQUIRED_TWEMOJI_ASSETS.iter().all(|name| assets.join(name).is_file());
    let png_count = std::fs::read_dir(&assets)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "png"))
        .take(MIN_TWEMOJI_ASSETS)
        .count();
    has_required && png_count >= MIN_TWEMOJI_ASSETS
}

/// Installs or repairs Twemoji assets with bounded retries.
pub async fn ensure_twemoji(resources_dir: &Path, proxy: Option<&str>) -> bool {
    let emoji_dir = resources_dir.join("emoji");
    if twemoji_is_complete(&emoji_dir) {
        return true;
    }
    for attempt in 1..=TWEMOJI_MAX_ATTEMPTS {
        if install_local_twemoji(&emoji_dir) {
            tracing::info!("已从本地压缩包初始化 emoji 资源，无需下载");
            return true;
        }
        tracing::info!(attempt, "正在下载 emoji 资源包，下载地址：{TWEMOJI_DOWNLOAD_URL}");
        let Err(error) = download_and_extract_twemoji(&emoji_dir, proxy).await else {
            tracing::info!(attempt, "emoji 资源包初始化完成");
            return true;
        };
        tracing::warn!(attempt, "初始化 emoji 资源包失败：{error}");
        if attempt == 1 {
            tracing::warn!(
                "可在配置文件中设置 HTTP 代理 network.httpProxy，或手动下载 {TWEMOJI_DOWNLOAD_URL} 并保存为 {}。重启后自动解压。",
                emoji_dir.join(TWEMOJI_ARCHIVES[0]).display()
            );
        }
        if attempt < TWEMOJI_MAX_ATTEMPTS {
            tokio::time::sleep(std::time::Duration::from_secs(attempt as u64)).await;
        }
    }
    tracing::warn!("emoji 资源仍未就绪，图片中的非内置 emoji 将退化显示");
    false
}

fn install_local_twemoji(emoji_dir: &Path) -> bool {
    for name in TWEMOJI_ARCHIVES {
        let path = emoji_dir.join(name);
        if !path.is_file() {
            continue;
        }
        tracing::info!("正在解压本地 emoji 资源包：{}", path.display());
        let result = std::fs::File::open(&path)
            .map_err(|e| format!("打开压缩包失败：{e}"))
            .and_then(|file| extract_twemoji_zip(file, emoji_dir));
        match result {
            Ok(()) => return true,
            Err(error) => tracing::warn!("本地 emoji 资源包 {} 不可用，已跳过：{error}", path.display()),
        }
    }
    false
}

async fn download_and_extract_twemoji(emoji_dir: &Path, proxy: Option<&str>) -> Result<(), String> {
    std::fs::create_dir_all(emoji_dir).map_err(|e| format!("创建 {} 失败: {e}", emoji_dir.display()))?;
    let mut builder = reqwest::Client::builder()
        .tls_backend_preconfigured((*crate::tls::reqwest_tls_config()).clone())
        .user_agent("curl/8.0 koipy/1.0")
        .connect_timeout(TWEMOJI_CONNECT_TIMEOUT)
        .timeout(TWEMOJI_REQUEST_TIMEOUT);
    if let Some(proxy) = proxy.map(str::trim).filter(|p| !p.is_empty()) {
        builder = builder.proxy(reqwest::Proxy::all(proxy).map_err(|e| format!("代理地址无效: {e}"))?);
    }
    let client = builder.build().map_err(|e| format!("HTTP 客户端构造失败: {e}"))?;

    let bytes = client
        .get(TWEMOJI_DOWNLOAD_URL)
        .send()
        .await
        .map_err(|e| format!("下载 emoji 资源包失败: {e}"))?
        .error_for_status()
        .map_err(|e| format!("下载 emoji 资源包失败: {e}"))?
        .bytes()
        .await
        .map_err(|e| format!("读取 emoji 资源包失败: {e}"))?;
    // Keep manual downloads intact even if they arrive during a request.
    extract_twemoji_zip(std::io::Cursor::new(bytes), emoji_dir)
}

/// Extracts Twemoji assets from a local file or downloaded bytes.
fn extract_twemoji_zip(reader: impl std::io::Read + std::io::Seek, emoji_dir: &Path) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(reader).map_err(|e| format!("读取 zip 失败: {e}"))?;
    let target_root = emoji_dir.join("twemoji");
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|e| format!("读取 zip 条目失败: {e}"))?;
        let Some((_, rest)) = entry.name().split_once('/') else {
            continue;
        };
        if entry.is_dir() || rest.contains(['\\', ':']) || rest.split('/').any(|seg| matches!(seg, "" | "." | "..")) {
            continue;
        }
        let out = target_root.join(rest);
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建目录 {} 失败: {e}", parent.display()))?;
        }
        let mut out_file = std::fs::File::create(&out).map_err(|e| format!("创建 {} 失败: {e}", out.display()))?;
        std::io::copy(&mut entry, &mut out_file).map_err(|e| format!("写入 {} 失败: {e}", out.display()))?;
    }
    if !twemoji_is_complete(emoji_dir) {
        return Err("解压后的 Twemoji 资源不完整".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    use super::*;

    #[test]
    fn emoji_table_loaded() {
        assert!(emoji_table().len() > 3000, "emoji 表过小");
        assert!(emoji_max_len() >= 8);
        assert!(!emoji_table().iter().any(|entry| entry.is_ascii()));
    }

    #[test]
    fn tokenize_mixed_text() {
        let nodes = to_nodes("版本=2.0 🧬测试");
        assert_eq!(nodes.len(), 1);
        let line = &nodes[0];
        assert_eq!(line[0].content, "版本=2.0 ");
        assert!(!line[0].is_emoji);
        assert_eq!(line[1].content, "🧬");
        assert!(line[1].is_emoji);
        assert_eq!(line[2].content, "测试");
    }

    #[test]
    fn tokenize_sequence_emojis() {
        // 4️⃣ = U+0034 U+FE0F U+20E3，twemoji 文件名 34-20e3.png（fe0f 被回退逻辑去掉）
        let nodes = to_nodes("4️⃣");
        assert_eq!(nodes.len(), 1);
        assert!(nodes[0][0].is_emoji);
        assert_eq!(nodes[0][0].content, "4️⃣");
    }

    #[test]
    fn twemoji_lookup_with_fallback() {
        let src = TwemojiLocalSource::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../resources"));
        let p = src.get_file_path("🧬").expect("🧬 应能找到 1f9ec.png");
        assert!(p.to_string_lossy().ends_with("1f9ec.png"));
        let p2 = src.get_file_path("4️⃣");
        assert!(p2.is_some(), "keycap 回退应命中 34-20e3.png");
        assert!(src.get_file_path("Å").is_none());
    }

    #[test]
    fn health_report_emoji_assets_are_available_for_fallback() {
        let source = TwemojiLocalSource::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../resources"));
        for emoji in ["🟩", "🟨", "🟧", "🧊", "❌", "🔴", "⚠️", "⏳", "✅"] {
            let path = source
                .get_file_path(emoji)
                .unwrap_or_else(|| panic!("missing health emoji {emoji}"));
            assert!(path.is_file(), "missing health emoji asset: {}", path.display());
            assert!(is_emoji(emoji), "unrecognized health emoji {emoji}");
        }
    }

    #[test]
    fn plain_text_single_node() {
        let nodes = to_nodes("节点名称|类型|HTTP(S)延迟");
        assert_eq!(nodes[0].len(), 1);
        assert!(!nodes[0][0].is_emoji);
    }

    /// dev 分支 `2dabfac`：磁盘文件名带 FE0F 而输入不带 → 只能靠 `asset_index` 反查。
    #[test]
    fn twemoji_asset_index_resolves_missing_variation_selector() {
        let src = TwemojiLocalSource::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../resources"));
        let p = src
            .get_file_path("👨\u{200d}❤\u{200d}👨")
            .expect("应经 asset_index 命中");
        assert!(
            p.to_string_lossy().ends_with("1f468-200d-2764-fe0f-200d-1f468.png"),
            "实际: {}",
            p.display()
        );
        // 无 FE0F 的 keycap
        let p = src.get_file_path("4⃣").expect("应命中 34-20e3.png");
        assert!(p.to_string_lossy().ends_with("34-20e3.png"), "实际: {}", p.display());
    }

    /// Checks that keycaps without a variation selector are recognized.
    #[test]
    fn emoji_table_covers_unqualified_keycaps() {
        assert!(is_emoji("4⃣"));
        assert!(is_emoji("#⃣"));
        assert!(emoji_table().len() > 4600, "表应已扩到 EMOJI_DATA 规模");
        let nodes = to_nodes("4⃣");
        assert_eq!(nodes[0].len(), 1);
        assert!(nodes[0][0].is_emoji);
    }

    #[test]
    fn incomplete_twemoji_directory_is_rejected() {
        let dir = std::env::temp_dir().join(format!("koipy-emoji-incomplete-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("emoji/twemoji")).unwrap();
        assert!(!twemoji_is_complete(&dir.join("emoji")));
        assert!(twemoji_is_complete(Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../resources/emoji"
        ))));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 资源已在本地时 `ensure_twemoji` 直接返回 `true`（不联网）。
    #[tokio::test]
    async fn ensure_twemoji_short_circuits_when_present() {
        let dir = std::env::temp_dir().join(format!("koipy-emoji-present-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let assets = dir.join("emoji/twemoji/assets/72x72");
        std::fs::create_dir_all(&assets).unwrap();
        for name in REQUIRED_TWEMOJI_ASSETS {
            std::fs::write(assets.join(name), b"asset").unwrap();
        }
        for index in 0..MIN_TWEMOJI_ASSETS {
            std::fs::write(assets.join(format!("{index}.png")), b"asset").unwrap();
        }
        assert!(twemoji_is_complete(&dir.join("emoji")));
        assert!(ensure_twemoji(&dir, None).await);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn local_twemoji_archives_work_offline_and_survive_installation() {
        use std::io::Write;

        let dir = std::env::temp_dir().join(format!("koipy-emoji-local-{}", std::process::id()));
        let emoji_dir = dir.join("emoji");
        std::fs::create_dir_all(&emoji_dir).unwrap();
        let path = emoji_dir.join("twemoji.zip");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        let names = REQUIRED_TWEMOJI_ASSETS
            .into_iter()
            .map(String::from)
            .chain((0..MIN_TWEMOJI_ASSETS).map(|i| format!("1f{i:04x}.png")));
        for name in names {
            writer
                .start_file(format!("twemoji-14.0.2/assets/72x72/{name}"), options)
                .unwrap();
            writer.write_all(b"PNG").unwrap();
        }
        writer.finish().unwrap();
        assert!(ensure_twemoji(&dir, Some("http://[invalid")).await);
        assert!(path.is_file());
        assert!(twemoji_is_complete(&emoji_dir));

        let github_path = emoji_dir.join("twemoji-14.0.2.zip");
        std::fs::rename(&path, &github_path).unwrap();
        std::fs::write(&path, b"incomplete download").unwrap();
        std::fs::remove_file(emoji_dir.join("twemoji/assets/72x72/2705.png")).unwrap();
        assert!(!twemoji_is_complete(&emoji_dir));
        assert!(ensure_twemoji(&dir, Some("http://[invalid")).await);
        assert!(github_path.is_file());
        assert_eq!(std::fs::read(&path).unwrap(), b"incomplete download");
        assert!(twemoji_is_complete(&emoji_dir));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Checks that extraction removes the archive's enclosing directory.
    #[test]
    fn extract_strips_top_level_dir() {
        use std::io::Write;

        let dir = std::env::temp_dir().join(format!("koipy-emoji-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let zip_path = dir.join("twemoji.zip");

        let file = std::fs::File::create(&zip_path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let options: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default();
        writer
            .start_file("twemoji-14.0.2/assets/72x72/1f600.png", options)
            .unwrap();
        writer.write_all(b"PNG").unwrap();
        writer.finish().unwrap();

        let emoji_dir = dir.join("emoji");
        std::fs::create_dir_all(&emoji_dir).unwrap();
        let error = extract_twemoji_zip(std::fs::File::open(&zip_path).unwrap(), &emoji_dir).unwrap_err();
        assert!(error.contains("不完整"));
        assert!(
            emoji_dir
                .join("twemoji")
                .join("assets")
                .join("72x72")
                .join("1f600.png")
                .is_file(),
            "应落到 emoji/twemoji/assets/72x72/1f600.png"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
