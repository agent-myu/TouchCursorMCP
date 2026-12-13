//! トレイアイコンの動的合成に関する純粋ロジック。
//!
//! テンプレート（枠なしの地 `tray-base-*` と、枠の輝度マスク
//! `tray-frame-mask-*`／`tray-frame-dashed-mask-*`）へ、状態に
//! 応じた色を「base + 色 × マスク輝度 / 255」で乗算加算し、
//! 共有状態と連動した見た目のアイコン画像を作る。HICON 化や
//! キャッシュといった Win32 側の都合は bin 側の `trayicon`
//! モジュールが担い、ここはピクセル計算だけを持つ。

/// 待機中（未共有）の枠色。暗グレーで、破線マスクと組にする
pub const IDLE_RGB: (u8, u8, u8) = (104, 110, 120);
/// エラー（ポート使用中など）の枠色。赤で、実線マスクと組にする
pub const ERROR_RGB: (u8, u8, u8) = (238, 68, 56);
/// 更新中（更新確認／ダウンロード中）の枠色。シアンで、
/// 実線マスクと組にする（TouchCursor 側の更新色と統一）
pub const UPDATING_RGB: (u8, u8, u8) = (46, 198, 255);

/// COLORREF (0x00BBGGRR) を (R, G, B) に直す。`frame_color`
/// 設定は COLORREF で保持されているので、合成色として使う
/// ときにこの変換が要る
pub fn colorref_to_rgb(colorref: u32) -> (u8, u8, u8) {
    (
        (colorref & 0xFF) as u8,
        ((colorref >> 8) & 0xFF) as u8,
        ((colorref >> 16) & 0xFF) as u8,
    )
}

/// 1 チャンネルの合成：`base + color * mask / 255`（255 で頭打ち）
pub fn blend_channel(base: u8, color: u8, mask: u8) -> u8 {
    (base as u32 + (color as u32 * mask as u32) / 255).min(255) as u8
}

/// base の RGBA ピクセル列へ、マスクの輝度で色を乗算加算した
/// 新しい RGBA 列を返す。マスクは base と同じ画素数の
/// グレースケール（1 画素 1 バイト）。アルファは base のものを
/// そのまま引き継ぐ。画素数が合わなければ None
pub fn compose_rgba(base: &[u8], mask_luma: &[u8], rgb: (u8, u8, u8)) -> Option<Vec<u8>> {
    if base.len() % 4 != 0 || base.len() / 4 != mask_luma.len() {
        return None;
    }
    let mut out = Vec::with_capacity(base.len());
    for (px, &m) in base.chunks_exact(4).zip(mask_luma.iter()) {
        out.push(blend_channel(px[0], rgb.0, m));
        out.push(blend_channel(px[1], rgb.1, m));
        out.push(blend_channel(px[2], rgb.2, m));
        out.push(px[3]);
    }
    Some(out)
}

/// PNG バイト列同士から合成済み RGBA を作る（base はカラー、
/// mask はグレースケール PNG）。デコードできない、または
/// 寸法が合わなければ None。戻り値は (幅, 高さ, RGBA 列)
pub fn compose_icon_rgba(
    base_png: &[u8],
    mask_png: &[u8],
    rgb: (u8, u8, u8),
) -> Option<(u32, u32, Vec<u8>)> {
    let base = image::load_from_memory_with_format(base_png, image::ImageFormat::Png)
        .ok()?
        .to_rgba8();
    let mask = image::load_from_memory_with_format(mask_png, image::ImageFormat::Png)
        .ok()?
        .to_luma8();
    if base.dimensions() != mask.dimensions() {
        return None;
    }
    let (w, h) = base.dimensions();
    let rgba = compose_rgba(base.as_raw(), mask.as_raw(), rgb)?;
    Some((w, h, rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colorref_splits_into_rgb() {
        // COLORREF の赤 (ini 表記 FF0000) は 0x000000FF
        assert_eq!(colorref_to_rgb(0x000000FF), (255, 0, 0));
        assert_eq!(colorref_to_rgb(0x0000FF00), (0, 255, 0));
        assert_eq!(colorref_to_rgb(0x00FF0000), (0, 0, 255));
        // 任意の色: COLORREF 0x0034AB12 は R=0x12, G=0xAB, B=0x34
        assert_eq!(colorref_to_rgb(0x0034AB12), (0x12, 0xAB, 0x34));
    }

    #[test]
    fn blend_channel_endpoints_and_clamp() {
        // マスク 0 なら base そのまま
        assert_eq!(blend_channel(22, 255, 0), 22);
        // マスク最大なら base + 色 (頭打ちなし)
        assert_eq!(blend_channel(22, 100, 255), 122);
        // 合計が 255 を超えたら 255 で止まる
        assert_eq!(blend_channel(200, 200, 255), 255);
        // 中間: 128 * 128 / 255 = 64 (小数切り捨て)
        assert_eq!(blend_channel(0, 128, 128), 64);
    }

    #[test]
    fn compose_rgba_applies_mask_per_pixel() {
        // 2 画素: 片方はマスク 0 (無変化)、片方はマスク最大
        let base = [10, 20, 30, 255, 100, 110, 120, 128];
        let mask = [0, 255];
        let out = compose_rgba(&base, &mask, (50, 60, 70)).unwrap();
        assert_eq!(&out[0..4], &[10, 20, 30, 255]);
        assert_eq!(&out[4..8], &[150, 170, 190, 128]); // アルファは引き継ぐ
    }

    #[test]
    fn compose_rgba_rejects_mismatched_lengths() {
        // マスクの画素数が足りない
        assert!(compose_rgba(&[0, 0, 0, 255], &[], (1, 2, 3)).is_none());
        // base が 4 バイト単位でない
        assert!(compose_rgba(&[0, 0, 0], &[0], (1, 2, 3)).is_none());
    }

    /// テスト用の小さな PNG バイト列を作る
    fn png_bytes(img: image::DynamicImage) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
        buf.into_inner()
    }

    #[test]
    fn compose_icon_rgba_from_png_bytes() {
        // 地は一様な (16, 16, 16)、マスクは左半分 0・右半分 255
        let base = png_bytes(image::DynamicImage::ImageRgba8(
            image::RgbaImage::from_pixel(4, 2, image::Rgba([16, 16, 16, 255])),
        ));
        let mut mask_img = image::GrayImage::new(4, 2);
        for x in 2..4 {
            for y in 0..2 {
                mask_img.put_pixel(x, y, image::Luma([255]));
            }
        }
        let mask = png_bytes(image::DynamicImage::ImageLuma8(mask_img));
        let (w, h, rgba) = compose_icon_rgba(&base, &mask, (200, 100, 0)).unwrap();
        assert_eq!((w, h), (4, 2));
        // 左半分は無変化、右半分は色が乗る
        assert_eq!(&rgba[0..4], &[16, 16, 16, 255]);
        assert_eq!(&rgba[8..12], &[216, 116, 16, 255]);
    }

    #[test]
    fn compose_icon_rgba_rejects_size_mismatch_and_garbage() {
        let base = png_bytes(image::DynamicImage::ImageRgba8(
            image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 0, 255])),
        ));
        let mask = png_bytes(image::DynamicImage::ImageLuma8(image::GrayImage::new(2, 2)));
        assert!(compose_icon_rgba(&base, &mask, (1, 2, 3)).is_none());
        assert!(compose_icon_rgba(b"not a png", &mask, (1, 2, 3)).is_none());
    }
}
