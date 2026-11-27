use gpui::{Bounds, Pixels, point, px, size};

/// Paint contiguous terminal graphics with cell geometry. Font advances and
/// ascenders can leave seams where adjoining cells draw the same shape.
pub(super) fn solid_glyph(
    text: &str,
    cell: Bounds<Pixels>,
    font_size: f32,
    scale: f32,
) -> Option<Bounds<Pixels>> {
    let mut characters = text.chars();
    let character = characters.next()?;
    if characters.next().is_some() {
        return None;
    }
    let width = cell.size.width;
    let height = cell.size.height;
    let snap = |value: Pixels| px((f32::from(value) * scale).round() / scale);
    let (left, top, right, bottom) = match character {
        '│' | '┃' | '╵' | '╷' | '╹' | '╻' => {
            let weight = if matches!(character, '┃' | '╹' | '╻') {
                3.
            } else {
                1.
            };
            let stroke = px((font_size * scale * weight / 12.).round().max(1.) / scale).min(width);
            let left = (width - stroke) / 2.;
            let (top, bottom) = match character {
                '╵' | '╹' => (px(0.), height / 2.),
                '╷' | '╻' => (height / 2., height),
                _ => (px(0.), height),
            };
            (left, top, left + stroke, bottom)
        }
        '▀' => (px(0.), px(0.), width, height / 2.),
        '▁'..='█' => {
            let eighths = character as u32 - '▁' as u32 + 1;
            (px(0.), height * (1. - eighths as f32 / 8.), width, height)
        }
        '▉'..='▏' => {
            let eighths = '▏' as u32 - character as u32 + 1;
            (px(0.), px(0.), width * (eighths as f32 / 8.), height)
        }
        '▐' => (width / 2., px(0.), width, height),
        '▔' => (px(0.), px(0.), width, height / 8.),
        '▕' => (width * (7. / 8.), px(0.), width, height),
        _ => return None,
    };
    let origin = point(snap(cell.origin.x + left), snap(cell.origin.y + top));
    let end = point(snap(cell.origin.x + right), snap(cell.origin.y + bottom));
    Some(Bounds::new(
        origin,
        size(end.x - origin.x, end.y - origin.y),
    ))
}
