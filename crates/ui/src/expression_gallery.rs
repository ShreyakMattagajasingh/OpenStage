#[derive(Debug, Clone)]
pub struct ExpressionPresetRow {
    pub id: String,
    pub label: String,
    pub active: bool,
}

pub fn build_expression_gallery(
    presets: &[(&str, &str)],
    active_id: Option<&str>,
) -> Vec<ExpressionPresetRow> {
    presets
        .iter()
        .map(|(id, label)| ExpressionPresetRow {
            id: id.to_string(),
            label: label.to_string(),
            active: active_id == Some(id),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRESETS: &[(&str, &str)] = &[
        ("neutral", "Neutral"),
        ("happy", "Happy"),
        ("sad", "Sad"),
        ("surprised", "Surprised"),
        ("angry", "Angry"),
    ];

    #[test]
    fn expression_gallery_order_preserved() {
        let rows = build_expression_gallery(PRESETS, None);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].id, "neutral");
        assert_eq!(rows[1].id, "happy");
        assert_eq!(rows[2].id, "sad");
        assert_eq!(rows[3].id, "surprised");
        assert_eq!(rows[4].id, "angry");
    }

    #[test]
    fn expression_gallery_active_highlighted() {
        let rows = build_expression_gallery(PRESETS, Some("sad"));
        let active: Vec<_> = rows.iter().filter(|r| r.active).collect();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, "sad");
        assert!(!rows[0].active);
        assert!(!rows[1].active);
    }
}
