//! 动画视频导出：对应 `utils/export.py::KoiAnimeDraw`。
//!
//! 帧渲染复用 [`KoiDraw::render_frame`]（`frame_index >= 0` 时正文逐字符
//! 上彩虹色），ffmpeg 子进程用 `tokio::process::Command` 以 rawvideo 管道
//! 喂帧，命令行参数与 ffmpeg-python 生成的 argv 一致。

use std::path::{Path, PathBuf};

use image::RgbaImage;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::Result;
use crate::export::koi_draw::KoiDraw;
use crate::export::{finalize_tail, next_export_time, sanitize_file_stem};

/// 对应 `KoiAnimeDraw`（`is_anime` 恒为 True，高度判断在原版已被注释）。
#[derive(Debug)]
pub struct KoiAnimeDraw {
    inner: KoiDraw,
}

impl KoiAnimeDraw {
    pub fn new(inner: KoiDraw) -> Self {
        Self { inner }
    }

    pub fn inner(&self) -> &KoiDraw {
        &self.inner
    }

    pub fn is_anime(&self) -> bool {
        true
    }

    /// 对应每帧 `super().draw(inmemory=True, frame_index=...)` 的像素产物：
    /// 渲染 → 水印 → convert("RGB") → invert/quantize 尾处理 → RGB24 字节。
    pub fn render_frame_bytes(&self, frame_index: i64) -> Result<(u32, u32, Vec<u8>)> {
        let mut canvas = self.inner.render_frame(frame_index)?;
        finalize_tail(&mut canvas, self.inner.cfg.image.invert, self.inner.cfg.image.compress);
        let (w, h) = canvas.size();
        let rgb = canvas.to_rgb();
        Ok((w, h, rgb.into_raw()))
    }

    /// 对应 `KoiAnimeDraw.draw(frames, fps)`：逐帧写 ffmpeg stdin，产出 MP4。
    ///
    /// 返回 `(视频路径, 首帧尺寸)`。真实编码需要环境里有 ffmpeg；本机无 ffmpeg
    /// 时返回与原版一致的错误文案。
    pub async fn draw_video(&self, output_dir: &Path, frames: u32, fps: u32) -> Result<(PathBuf, (u32, u32))> {
        let video_name = format!(
            "{}-{}.mp4",
            next_export_time(),
            sanitize_file_stem(self.inner.cfg.slavereq.task_site.trim_start_matches('*'))
        );
        let video_save_path = output_dir.join(video_name);

        let mut child: Option<tokio::process::Child> = None;
        let mut stdin: Option<tokio::process::ChildStdin> = None;
        let mut first_frame_size: Option<(u32, u32)> = None;

        for frame_index in 0..i64::from(frames) {
            let (width, height, frame_bytes) = self.render_frame_bytes(frame_index)?;
            if first_frame_size.is_none() {
                first_frame_size = Some((width, height));
                let args = build_ffmpeg_args(width, height, fps, &video_save_path);
                let mut cmd = Command::new("ffmpeg");
                cmd.args(&args)
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
                let mut spawned = cmd
                    .spawn()
                    .map_err(|_| crate::Error::draw("系统找不到 FFmpeg 程序，请安装或检查环境变量"))?;
                stdin = spawned.stdin.take();
                child = Some(spawned);
            }

            match stdin.as_mut() {
                Some(si) => {
                    si.write_all(&frame_bytes)
                        .await
                        .map_err(|e| crate::Error::draw(format!("写入 ffmpeg 帧数据失败: {e}")))?;
                }
                // 对应 `raise KoiError(lang.KoiError_1)`
                None => return Err(crate::Error::draw("FFmpeg 进程未正确启动")),
            }
        }

        match (child, stdin) {
            // 对应 `process.stdin.close(); process.wait()`
            (Some(mut c), Some(mut si)) => {
                si.shutdown()
                    .await
                    .map_err(|e| crate::Error::draw(format!("关闭 ffmpeg stdin 失败: {e}")))?;
                let _ = c.wait().await;
            }
            // 对应 `raise KoiError("没有可绘制的帧或 FFmpeg 进程未能启动。")`
            _ => {
                return Err(crate::Error::draw("没有可绘制的帧或 FFmpeg 进程未能启动。"));
            }
        }
        Ok((video_save_path, first_frame_size.unwrap_or((0, 0))))
    }

    /// 同步版 [`Self::draw_video`]：用 `std::process` 阻塞喂帧。
    ///
    /// 供 `spawn_blocking` 调用 —— [`KoiDraw`] 内部持有 `RefCell` 与
    /// `Box<dyn TextMeter>`，**不是 `Sync`**，因此异步版不能跨 `await` 持有它
    /// 出现在 `tokio::spawn` 的 future 里。
    pub fn draw_video_blocking(&self, output_dir: &Path, frames: u32, fps: u32) -> Result<(PathBuf, (u32, u32))> {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let video_name = format!(
            "{}-{}.mp4",
            next_export_time(),
            sanitize_file_stem(self.inner.cfg.slavereq.task_site.trim_start_matches('*'))
        );
        let video_save_path = output_dir.join(video_name);

        let (width, height, first_frame) = self.render_frame_bytes(0)?;
        let args = build_ffmpeg_args(width, height, fps, &video_save_path);
        let mut child = Command::new("ffmpeg")
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| crate::Error::draw("系统找不到 FFmpeg 程序，请安装或检查环境变量"))?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| crate::Error::draw("FFmpeg 进程未正确启动"))?;
        stdin
            .write_all(&first_frame)
            .map_err(|e| crate::Error::draw(format!("写入 ffmpeg 帧数据失败: {e}")))?;
        for frame_index in 1..i64::from(frames) {
            let (_w, _h, bytes) = self.render_frame_bytes(frame_index)?;
            stdin
                .write_all(&bytes)
                .map_err(|e| crate::Error::draw(format!("写入 ffmpeg 帧数据失败: {e}")))?;
        }
        drop(stdin);
        let _ = child.wait();
        Ok((video_save_path, (width, height)))
    }
}

/// 对应 ffmpeg-python
/// `input('pipe:', format='rawvideo', pix_fmt='rgb24', s='WxH', r=fps)
///  .output(path, vcodec='libx264', preset='veryfast', crf=23,
///          pix_fmt='yuv420p', y='-y', vf='scale=trunc(iw/2)*2:trunc(ih/2)*2')`
/// 编译出的 argv（不含 `ffmpeg` 程序名本身）。
///
/// 注意 `y='-y'` 在 ffmpeg-python 里展开为 `-y -y`（重复的全局覆盖），忠实复刻。
pub fn build_ffmpeg_args(width: u32, height: u32, fps: u32, video_path: &Path) -> Vec<String> {
    vec![
        "-f".into(),
        "rawvideo".into(),
        "-pix_fmt".into(),
        "rgb24".into(),
        "-s".into(),
        format!("{width}x{height}"),
        "-r".into(),
        fps.to_string(),
        "-i".into(),
        "pipe:".into(),
        "-c:v".into(),
        "libx264".into(),
        "-preset".into(),
        "veryfast".into(),
        "-crf".into(),
        "23".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-y".into(),
        "-y".into(),
        "-vf".into(),
        "scale=trunc(iw/2)*2:trunc(ih/2)*2".into(),
        video_path.to_string_lossy().to_string(),
    ]
}

/// 首帧的 RGBA 图（供测试/预览用）。
pub fn first_frame_rgba(draw: &KoiDraw) -> Result<RgbaImage> {
    Ok(draw.render_frame(0)?.into_image())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    use super::*;

    #[test]
    fn ffmpeg_args_match_python_pipeline() {
        let args = build_ffmpeg_args(1920, 1080, 30, Path::new("out.mp4"));
        assert_eq!(
            args,
            vec![
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "-s",
                "1920x1080",
                "-r",
                "30",
                "-i",
                "pipe:",
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-crf",
                "23",
                "-pix_fmt",
                "yuv420p",
                "-y",
                "-y",
                "-vf",
                "scale=trunc(iw/2)*2:trunc(ih/2)*2",
                "out.mp4"
            ]
        );
    }
}
