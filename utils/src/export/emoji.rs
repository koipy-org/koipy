//! emoji 分词与 twemoji 本地源：对应 `pilmoji.helpers.to_nodes` 与
//! `utils/myemoji.py::TwemojiLocalSource` 的文件查找逻辑。

use std::path::{Path, PathBuf};

/// emoji 全表：与 koipy venv 的 `emoji==1.7.0` `EMOJI_DATA` 键集一致（4702 项，按长度降序）。
///
/// 对应 dev 分支 `2dabfac`（fix: some emojis not rendering）：原版把 `pilmoji.to_nodes`
/// 换成 `emoji.emoji_list`，而后者用 `EMOJI_DATA` 建 trie 做最长匹配 —— 表从原来的 3633 项
/// 扩到 4702 项（补回 `#⃣` / `4⃣` 这类**不带 FE0F** 的 keycap 等 1069 个）。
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
    EMOJI_TABLE.get_or_init(|| {
        EMOJI_LIST
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| {
                // 泄漏成 'static：进程级常量表，只初始化一次。
                Box::leak(l.to_string().into_boxed_str()) as &'static str
            })
            .collect()
    })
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

/// 对应 `pilmoji.NodeType`：本仓库只用 text / emoji。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub is_emoji: bool,
    pub content: String,
}

/// 对应 `RainbowDraw.split_nodes`（dev 分支 `2dabfac` 起原版不再用 `pilmoji.to_nodes`）：
/// 按行拆分并对每行做 emoji 最长匹配分词。
///
/// 原版 `split_nodes` 用 `emoji.emoji_list` —— 它内部拿 `EMOJI_DATA` 建 trie、
/// 从左到右**最长匹配**；这里等价地在每个位置从最长候选向下尝试。
/// 前提是 [`EMOJI_LIST`] 与 `EMOJI_DATA` 键集一致（旧表少 1069 项，已按修复重生成）。
pub fn to_nodes(text: &str) -> Vec<Vec<Node>> {
    let max_len = emoji_max_len();
    text.split('\n')
        .map(|line| {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let chars: Vec<char> = line.chars().collect();
            let mut nodes: Vec<Node> = Vec::new();
            // 候选字符串复用同一块堆缓冲：原先每个位置、每个候选长度都要
            // 分配一次 String（长图里是数十万次堆分配）。
            let mut cand = String::with_capacity(max_len * 4);
            let mut i = 0usize;
            while i < chars.len() {
                let mut matched: Option<usize> = None;
                let upper = if emoji_first_chars().contains(&chars[i]) {
                    max_len.min(chars.len() - i)
                } else {
                    0
                };
                // 等价于正则的长度降序 alternation：先长后短。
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
                        // 相邻同类节点合并，保持与逐 node 推进的宽度语义一致：
                        // 原版正则天然不会连续产出两个 emoji node，这里同理按单 node 处理。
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

/// 对应 `TwemojiLocalSource.get_file_path`：`72x72` PNG 查找 + 回退链。
///
/// 原版路径是相对 CWD 的 `./resources/...`，这里由调用方传入资源根目录。
///
/// 回退顺序（对应 dev 分支 `2dabfac` 之后的实现）：
/// 1. 原始码点直接命中；
/// 2. **整体去掉 VARIATION_SELECTOR(0xFE0F)** 后命中；
/// 3. **按 `asset_index` 反查真实文件名**（索引键同样是去 FE0F 的码点）；
/// 4. 去掉倒数第二个码点（皮肤色修饰符）；
/// 5. 再去掉最后一个（Combining Enclosing Keycap）。
///
/// 第 2/3 步是 `2dabfac` 新增的：全表扫下来有 **850 个 emoji** 靠它们才能定位到文件
/// （例如 `👨‍❤‍👨` → 磁盘上是 `1f468-200d-2764-fe0f-200d-1f468.png`）。
#[derive(Debug)]
pub struct TwemojiLocalSource {
    assets_dir: PathBuf,
}

/// 对应 `TwemojiLocalSource.VARIATION_SELECTOR`。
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

    /// 对应 `asset_index()`：把目录下 `.png` 的文件名建成
    /// 「去掉 FE0F 的码点元组 → 文件名」索引（同名先到先得，与原版 `setdefault` 一致）。
    ///
    /// 目录不存在时返回空索引（**不缓存空结果**，以便 emoji 资源包稍后下载完成）。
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

    /// 对应 `LocalSource.get_emoji`：文件存在才返回路径。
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

/// 对应 `myemoji.OpenmojiLocalSource.get_file_path`：
/// `resources/emoji/openmoji/{'04X' 码点 '-' 连接}.png`，无回退。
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

    /// 注意：Python 版 `get_file_path` **不检查文件存在性**（检查发生在
    /// `LocalSource.get_emoji` 打开文件时），这里同样无条件返回拼接路径。
    pub fn get_file_path(&self, emoji: &str) -> Option<PathBuf> {
        let name = emoji
            .chars()
            .map(|c| format!("{:04X}", c as u32))
            .collect::<Vec<_>>()
            .join("-");
        Some(self.assets_dir.join(format!("{name}.png")))
    }
}

/// 对应 `KoiDraw.__init__` 里的
/// `self.emoji_source = getattr(myemoji, _source) if _source in myemoji.__all__ else TwemojiLocalSource`。
///
/// 差异（已批准候选）：原版 11 个 `*PediaSource` 会按 emoji 逐个从
/// `em-content.zobj.net` 下载 PNG（需要 `emoji.demojize` 的别名库）；
/// Rust 侧渲染路径离线，不做网络取图，这些名字同样回退到 Twemoji 本地源。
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

    /// 差分测试用：命中种类名（对应 `getattr(myemoji, name).__name__`）。
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Twemoji(_) => "TwemojiLocalSource",
            Self::Openmoji(_) => "OpenmojiLocalSource",
        }
    }
}

/// twemoji 资源包下载地址（对应原版 `TwemojiLocalSource._download_url`）。
pub const TWEMOJI_DOWNLOAD_URL: &str = "https://github.com/twitter/twemoji/archive/refs/tags/v14.0.2.zip";

/// 对应 `bot/init/init.py::init_emoji`：`resources/emoji/twemoji` 不存在时下载并解压。
///
/// 返回 `true` 表示资源已就绪（本来就在，或下载解压成功）。
/// `proxy` 对应原版 `CONFIG.network.httpProxy`。
///
/// 注意：本地 `resources/emoji` 仍保留（本地开发/测试用）；打包产物（zip/tar.gz）
/// 会排除它，首次启动时由这里补齐。
pub async fn ensure_twemoji(resources_dir: &Path, proxy: Option<&str>) -> bool {
    let emoji_dir = resources_dir.join("emoji");
    if emoji_dir.join("twemoji").is_dir() {
        return true;
    }
    match download_and_extract_twemoji(resources_dir, proxy).await {
        Ok(()) => {
            tracing::info!("emoji 资源包初始化完成");
            true
        }
        Err(err) => {
            tracing::warn!(error = %err, "初始化 emoji 资源包失败（图片里的 emoji 将退化为方块）");
            false
        }
    }
}

async fn download_and_extract_twemoji(resources_dir: &Path, proxy: Option<&str>) -> Result<(), String> {
    let emoji_dir = resources_dir.join("emoji");
    std::fs::create_dir_all(&emoji_dir).map_err(|e| format!("创建 {} 失败: {e}", emoji_dir.display()))?;
    let zip_path = emoji_dir.join("twemoji.zip");

    // 对应原版 `ClientSession(headers={'user-agent': 'curl/8.0 koipy/1.0'})`。
    let mut builder = reqwest::Client::builder()
        .tls_backend_preconfigured((*crate::tls::reqwest_tls_config()).clone())
        .user_agent("curl/8.0 koipy/1.0")
        .timeout(std::time::Duration::from_secs(600));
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
    std::fs::write(&zip_path, &bytes).map_err(|e| format!("写入 {} 失败: {e}", zip_path.display()))?;

    let result = extract_twemoji_zip(&zip_path, &emoji_dir);
    let _ = std::fs::remove_file(&zip_path);
    result
}

/// 解压 zip，把顶层 `twemoji-<version>/` 的内容落到 `emoji/twemoji/`。
///
/// 对应原版 `init_emoji`：`unpack_archive` 到 `resources/emoji/` 后
/// 把 `twemoji*` 目录重命名为 `twemoji`（这里直接按顶层组件剥掉，效果等价）。
fn extract_twemoji_zip(zip_path: &Path, emoji_dir: &Path) -> Result<(), String> {
    let file = std::fs::File::open(zip_path).map_err(|e| format!("打开 zip 失败: {e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("读取 zip 失败: {e}"))?;
    let target_root = emoji_dir.join("twemoji");
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|e| format!("读取 zip 条目失败: {e}"))?;
        let name = entry.name().to_string();
        let Some((_top, rest)) = name.split_once('/') else {
            continue;
        };
        if rest.is_empty() || rest.split('/').any(|seg| seg == "..") {
            continue;
        }
        let out = target_root.join(rest);
        if entry.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| format!("创建目录 {} 失败: {e}", out.display()))?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建目录 {} 失败: {e}", parent.display()))?;
        }
        let mut out_file = std::fs::File::create(&out).map_err(|e| format!("创建 {} 失败: {e}", out.display()))?;
        std::io::copy(&mut entry, &mut out_file).map_err(|e| format!("写入 {} 失败: {e}", out.display()))?;
    }
    if !target_root.is_dir() {
        return Err("解压后未找到 twemoji 目录".to_string());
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

    /// 不带 FE0F 的 keycap 也要在表里（旧表 3633 项时缺失 1069 个）。
    #[test]
    fn emoji_table_covers_unqualified_keycaps() {
        assert!(is_emoji("4⃣"));
        assert!(is_emoji("#⃣"));
        assert!(emoji_table().len() > 4600, "表应已扩到 EMOJI_DATA 规模");
        let nodes = to_nodes("4⃣");
        assert_eq!(nodes[0].len(), 1);
        assert!(nodes[0][0].is_emoji);
    }

    /// 资源已在本地时 `ensure_twemoji` 直接返回 `true`（不联网）。
    #[tokio::test]
    async fn ensure_twemoji_short_circuits_when_present() {
        let dir = std::env::temp_dir().join(format!("koipy-emoji-present-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("emoji").join("twemoji")).unwrap();
        assert!(ensure_twemoji(&dir, None).await);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 解压时剥掉顶层 `twemoji-<version>/`（对应原版 `init_emoji` 的重命名）。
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
        extract_twemoji_zip(&zip_path, &emoji_dir).unwrap();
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
