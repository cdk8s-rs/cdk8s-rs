/// Declares a Kubernetes kind without a full Rust type: `apiVersion`, `kind`
/// and scope are fixed at compile time, the body is a JSON object
/// (`serde_json::Map`, field `.0`) kept exactly as read.
///
/// The last argument is `namespaced` or `cluster`. Attributes, doc comments
/// and a visibility may precede the name.
///
/// ```
/// cdk8s_core::untyped_resource!(
///     /// prometheus-operator's `ServiceMonitor`.
///     pub ServiceMonitor, "monitoring.coreos.com/v1", "ServiceMonitor", namespaced
/// );
///
/// use cdk8s_core::Resource;
/// let mut monitor = ServiceMonitor::default();
/// monitor.set_name("api".into());
/// assert_eq!(monitor.name(), Some("api"));
/// assert!(<ServiceMonitor as Resource>::NAMESPACED);
/// ```
#[macro_export]
macro_rules! untyped_resource {
    (@define [$($attr:tt)*] $vis:vis $name:ident, $api_version:literal, $kind:literal, $namespaced:literal) => {
        $($attr)*
        ///
        /// Its `Debug` shows the identity and the number of top-level keys,
        /// never the body, which may hold secrets.
        #[derive(Clone, Default, PartialEq)]
        $vis struct $name(
            pub $crate::__include::serde_json::Map<::std::string::String, $crate::__include::serde_json::Value>,
        );

        impl $crate::Resource for $name {
            const API_VERSION: &'static str = $api_version;
            const KIND: &'static str = $kind;
            const NAMESPACED: bool = $namespaced;

            fn name(&self) -> ::std::option::Option<&str> {
                self.0.get("metadata")?.get("name")?.as_str()
            }

            fn set_name(&mut self, name: ::std::string::String) {
                $crate::__include::set_name(&mut self.0, name);
            }
        }

        impl ::std::fmt::Debug for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                $crate::__include::debug_body(f, ::std::stringify!($name), $api_version, $kind, &self.0)
            }
        }

        impl $crate::__include::serde::Serialize for $name {
            fn serialize<S: $crate::__include::serde::Serializer>(&self, serializer: S) -> ::std::result::Result<S::Ok, S::Error> {
                $crate::__include::serde::Serialize::serialize(&self.0, serializer)
            }
        }

        impl<'de> $crate::__include::serde::Deserialize<'de> for $name {
            fn deserialize<D: $crate::__include::serde::Deserializer<'de>>(deserializer: D) -> ::std::result::Result<Self, D::Error> {
                <$crate::__include::serde_json::Map<::std::string::String, $crate::__include::serde_json::Value>
                    as $crate::__include::serde::Deserialize>::deserialize(deserializer).map(Self)
            }
        }
    };
    ($(#[$attr:meta])* $vis:vis $name:ident, $api_version:literal, $kind:literal, namespaced) => {
        $crate::untyped_resource!(@define [$(#[$attr])*] $vis $name, $api_version, $kind, true);
    };
    ($(#[$attr:meta])* $vis:vis $name:ident, $api_version:literal, $kind:literal, cluster) => {
        $crate::untyped_resource!(@define [$(#[$attr])*] $vis $name, $api_version, $kind, false);
    };
}
