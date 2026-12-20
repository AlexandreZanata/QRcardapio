//! Pure routing precedence for kitchen stations: product > category > default station.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutingRule {
    pub id: String,
    pub station_id: String,
    pub product_id: Option<String>,
    pub category_id: Option<String>,
}

/// Resolves the target station for an ordered item.
/// Precedence: explicit product rule > explicit category rule > default station.
pub fn resolve_station<'a>(
    product_id: Option<&str>,
    category_id: Option<&str>,
    rules: &'a [RoutingRule],
    default_station_id: Option<&'a str>,
) -> Option<&'a str> {
    if let Some(pid) = product_id
        && let Some(rule) = rules.iter().find(|r| r.product_id.as_deref() == Some(pid))
    {
        return Some(rule.station_id.as_str());
    }
    if let Some(cid) = category_id
        && let Some(rule) = rules.iter().find(|r| r.category_id.as_deref() == Some(cid))
    {
        return Some(rule.station_id.as_str());
    }
    default_station_id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn product_rule_beats_category_rule_beats_default() {
        let rules = vec![
            RoutingRule {
                id: "r1".into(),
                station_id: "grill".into(),
                product_id: Some("burger-1".into()),
                category_id: None,
            },
            RoutingRule {
                id: "r2".into(),
                station_id: "cold".into(),
                product_id: None,
                category_id: Some("cat-burgers".into()),
            },
        ];
        assert_eq!(
            resolve_station(Some("burger-1"), Some("cat-burgers"), &rules, Some("main")),
            Some("grill")
        );
        assert_eq!(
            resolve_station(Some("salad-1"), Some("cat-burgers"), &rules, Some("main")),
            Some("cold")
        );
        assert_eq!(
            resolve_station(Some("fries-1"), Some("cat-sides"), &rules, Some("main")),
            Some("main")
        );
        assert_eq!(
            resolve_station(Some("fries-1"), Some("cat-sides"), &rules, None),
            None
        );
    }
}
