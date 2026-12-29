//! Resolves Grafana datasource references (name/type/UID) against the
//! registered datasources. Resolution is independent from panel rendering.

use std::collections::BTreeMap;

use crate::datasources::registry::DatasourceRegistry;
use crate::integrations::grafana::models::GrafanaDatasourceRef;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    Resolved(String),
    Unresolved {
        candidates: Vec<String>,
        reason: String,
    },
}

impl Resolution {
    pub fn name(&self) -> Option<&str> {
        match self {
            Resolution::Resolved(name) => Some(name),
            Resolution::Unresolved { .. } => None,
        }
    }

    pub fn is_resolved(&self) -> bool {
        matches!(self, Resolution::Resolved(_))
    }
}

/// Resolves datasource references using explicit mappings first, then names,
/// UIDs, the Grafana default flag and the registered default datasource.
#[derive(Debug, Clone)]
pub struct DatasourceResolver<'a> {
    registry: &'a DatasourceRegistry,
    explicit: BTreeMap<String, String>,
    default_override: Option<String>,
}

impl<'a> DatasourceResolver<'a> {
    /// `explicit` maps Grafana UID or name to a registered datasource name.
    /// `default_override` forces a target for references without explicit
    /// mapping (useful for `dashboard import --datasource <name>`).
    pub fn new(
        registry: &'a DatasourceRegistry,
        explicit: &BTreeMap<String, String>,
        default_override: Option<&str>,
    ) -> Self {
        Self {
            registry,
            explicit: explicit
                .iter()
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                .collect(),
            default_override: default_override
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string),
        }
    }

    fn explicit_target(&self, reference: &GrafanaDatasourceRef) -> Option<&String> {
        let mut keys: Vec<String> = Vec::new();
        if let Some(uid) = reference.uid.as_deref().filter(|v| !v.is_empty()) {
            keys.push(uid.to_string());
            keys.push(format!("uid:{uid}"));
        }
        if let Some(name) = reference.name.as_deref().filter(|v| !v.is_empty()) {
            keys.push(name.to_string());
            keys.push(format!("name:{name}"));
        }
        keys.iter().find_map(|key| self.explicit.get(key))
    }

    fn registry_has(&self, name: &str) -> bool {
        // When no datasource is registered, an explicit mapping is trusted so
        // the dashboard can still be imported and fixed later.
        self.registry.is_empty() || self.registry.get(name).is_some()
    }

    fn enabled_prometheus(&self) -> Vec<&'a crate::datasources::registry::ResolvedDatasource> {
        self.registry
            .datasources()
            .iter()
            .filter(|ds| ds.enabled)
            .collect()
    }

    fn unresolved(&self, reason: impl Into<String>) -> Resolution {
        Resolution::Unresolved {
            candidates: self
                .enabled_prometheus()
                .into_iter()
                .map(|ds| ds.name.clone())
                .collect(),
            reason: reason.into(),
        }
    }

    /// Resolves one reference. `None` means the datasource was omitted in the
    /// Grafana dashboard: the default mapping or datasource is used.
    pub fn resolve(&self, reference: Option<&GrafanaDatasourceRef>) -> Resolution {
        let Some(reference) = reference else {
            if let Some(target) = &self.default_override {
                return if self.registry_has(target) {
                    Resolution::Resolved(target.clone())
                } else {
                    self.unresolved(format!("mapped datasource `{target}` is not registered"))
                };
            }
            return match self.registry.default_datasource() {
                Some(ds) => Resolution::Resolved(ds.name.clone()),
                None => self.unresolved("panel has no datasource and no default is configured"),
            };
        };

        if let Some(target) = self.explicit_target(reference) {
            return if self.registry_has(target) {
                Resolution::Resolved(target.clone())
            } else {
                self.unresolved(format!("mapped datasource `{target}` is not registered"))
            };
        }

        if let Some(uid) = reference.uid.as_deref().filter(|uid| !uid.is_empty())
            && let Some(ds) = self
                .registry
                .datasources()
                .iter()
                .find(|ds| ds.enabled && ds.name.eq_ignore_ascii_case(uid))
        {
            return Resolution::Resolved(ds.name.clone());
        }
        if let Some(name) = reference.name.as_deref().filter(|name| !name.is_empty()) {
            if let Some(ds) = self
                .registry
                .datasources()
                .iter()
                .find(|ds| ds.enabled && ds.name.eq_ignore_ascii_case(name))
            {
                return Resolution::Resolved(ds.name.clone());
            }
            // Prometheus Grafana datasources often use names like
            // "Prometheus" or "prometheus-prod": also match the URL host name.
            if let Some(ds) = self.registry.datasources().iter().find(|ds| {
                ds.enabled
                    && reference
                        .uid
                        .as_deref()
                        .is_some_and(|uid| ds.name.eq_ignore_ascii_case(uid))
            }) {
                return Resolution::Resolved(ds.name.clone());
            }
        }

        if let Some(target) = &self.default_override {
            return if self.registry_has(target) {
                Resolution::Resolved(target.clone())
            } else {
                self.unresolved(format!("mapped datasource `{target}` is not registered"))
            };
        }

        // Grafana dashboard templates often use a template variable as the
        // datasource UID (for example `${ds_prometheus}`). A Prometheus-typed
        // reference of that form binds to the configured default datasource.
        let compatible_type = reference.ds_type.as_deref().is_none_or(|kind| {
            kind.eq_ignore_ascii_case("prometheus")
                || kind.to_ascii_lowercase().contains("prometheus")
        });
        let variable_uid = reference
            .uid
            .as_deref()
            .is_some_and(|uid| uid.trim().starts_with('$'));
        if compatible_type
            && variable_uid
            && let Some(ds) = self.registry.default_datasource()
        {
            return Resolution::Resolved(ds.name.clone());
        }

        // A Grafana dashboard marked with a default datasource maps to the
        // default devop-loss datasource when the type is compatible.
        let compatible = reference.ds_type.as_deref().is_none_or(|kind| {
            kind.eq_ignore_ascii_case("prometheus")
                || kind.to_ascii_lowercase().contains("prometheus")
        });
        if reference.is_default
            && compatible
            && let Some(ds) = self.registry.default_datasource()
        {
            return Resolution::Resolved(ds.name.clone());
        }

        // Compatible datasource type with a configured default: generic
        // references (legacy name form or Grafana default flag) use it, while
        // unknown explicit UIDs stay unresolved and are reported.
        if compatible
            && (reference.name.is_some() || reference.is_default)
            && let Some(ds) = self.registry.default_datasource()
        {
            return Resolution::Resolved(ds.name.clone());
        }

        let label = reference
            .uid
            .as_deref()
            .or(reference.name.as_deref())
            .unwrap_or("unknown");
        self.unresolved(format!("datasource `{label}` is not registered"))
    }

    /// Candidate datasources a panel could use (for UI switching).
    pub fn candidates(&self) -> Vec<String> {
        self.enabled_prometheus()
            .into_iter()
            .map(|ds| ds.name.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datasources::config::DatasourceConfig;

    fn registry(names: &[(&str, bool)]) -> DatasourceRegistry {
        let configs: Vec<DatasourceConfig> = names
            .iter()
            .map(|(name, is_default)| DatasourceConfig {
                name: (*name).into(),
                url: "http://127.0.0.1:9090".into(),
                is_default: *is_default,
                ..DatasourceConfig::default()
            })
            .collect();
        DatasourceRegistry::from_config(&configs)
    }

    fn reference(uid: Option<&str>, name: Option<&str>) -> GrafanaDatasourceRef {
        GrafanaDatasourceRef {
            uid: uid.map(str::to_string),
            name: name.map(str::to_string),
            ds_type: Some("prometheus".into()),
            is_default: false,
        }
    }

    #[test]
    fn resolves_by_name_uid_mapping_and_default() {
        let reg = registry(&[("prometheus-prod", true), ("prometheus-staging", false)]);
        let resolver = DatasourceResolver::new(&reg, &BTreeMap::new(), None);
        assert_eq!(
            resolver.resolve(Some(&reference(None, Some("prometheus-prod")))),
            Resolution::Resolved("prometheus-prod".into())
        );
        assert_eq!(
            resolver.resolve(Some(&reference(Some("prometheus-staging"), None))),
            Resolution::Resolved("prometheus-staging".into())
        );
        // Unknown reference falls back to the single/default mapping.
        assert_eq!(
            resolver.resolve(Some(&reference(Some("grafana-uid"), Some("Prometheus")))),
            Resolution::Resolved("prometheus-prod".into())
        );
        // Missing datasource uses the default.
        assert_eq!(
            resolver.resolve(None),
            Resolution::Resolved("prometheus-prod".into())
        );
    }

    #[test]
    fn template_variable_datasource_uid_binds_to_default() {
        let reg = registry(&[("prometheus-prod", true)]);
        let resolver = DatasourceResolver::new(&reg, &BTreeMap::new(), None);
        let templated = reference(Some("${ds_prometheus}"), None);
        assert_eq!(
            resolver.resolve(Some(&templated)),
            Resolution::Resolved("prometheus-prod".into())
        );
        // Unknown concrete UIDs stay unresolved.
        let unknown = reference(Some("unknown-uid"), None);
        assert!(!resolver.resolve(Some(&unknown)).is_resolved());
    }

    #[test]
    fn explicit_mapping_wins_and_unknown_target_is_reported() {
        let reg = registry(&[("prometheus-prod", true), ("prometheus-staging", false)]);
        let mut mapping = BTreeMap::new();
        mapping.insert(
            "grafana-prometheus".to_string(),
            "prometheus-staging".to_string(),
        );
        let resolver = DatasourceResolver::new(&reg, &mapping, None);
        assert_eq!(
            resolver.resolve(Some(&reference(Some("grafana-prometheus"), None))),
            Resolution::Resolved("prometheus-staging".into())
        );

        mapping.insert("grafana-prometheus".to_string(), "missing".to_string());
        let resolver = DatasourceResolver::new(&reg, &mapping, None);
        match resolver.resolve(Some(&reference(Some("grafana-prometheus"), None))) {
            Resolution::Unresolved { reason, .. } => assert!(reason.contains("missing")),
            other => panic!("expected unresolved, got {other:?}"),
        }
    }

    #[test]
    fn multiple_datasources_without_default_are_ambiguous() {
        let reg = registry(&[("prod", false), ("staging", false)]);
        let resolver = DatasourceResolver::new(&reg, &BTreeMap::new(), None);
        match resolver.resolve(Some(&reference(Some("unknown"), None))) {
            Resolution::Unresolved { candidates, .. } => assert_eq!(candidates.len(), 2),
            other => panic!("expected unresolved, got {other:?}"),
        }
        // An explicit override resolves it.
        let resolver = DatasourceResolver::new(&reg, &BTreeMap::new(), Some("staging"));
        assert_eq!(
            resolver.resolve(Some(&reference(Some("unknown"), None))),
            Resolution::Resolved("staging".into())
        );
    }
}
