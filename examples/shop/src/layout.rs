//! A custom layout: one directory per namespace, `cluster/` for objects
//! without a namespace, and in each the file names of the built-in layout,
//! `<kind>-<name>.yaml`: the layout of a repository that a GitOps tool applies
//! namespace by namespace.
//!
//! A layout sees no namespace both for a cluster-scoped object and for a
//! namespaced one that has none, and only the first belongs in `cluster/`.
//! The shop's chart has a namespace, and `tests/app.rs` checks with
//! `App::render` that `cluster/` holds cluster-scoped objects only.

use cdk8s_core::{LayoutEntry, OutputLayout, OutputPath};

pub struct ByNamespace;

impl OutputLayout for ByNamespace {
    fn path(&self, entry: &LayoutEntry<'_>) -> OutputPath {
        // The built-in file names, `<kind>-<name>.yaml`, in a directory per namespace.
        let dir = OutputPath::encode(entry.namespace().unwrap_or("cluster"));
        OutputPath::in_dir(dir, entry.resource_file_name())
    }
}

#[cfg(test)]
mod tests {
    use cdk8s_core::{App, Chart, Resource, untyped_resource};

    use super::*;

    untyped_resource!(Widget, "example.com/v1", "WidgetThing", namespaced);
    untyped_resource!(Realm, "example.com/v1", "Realm", cluster);

    fn named<R: Resource + Default>(name: &str) -> R {
        let mut resource = R::default();
        resource.set_name(name.into());
        resource
    }

    #[test]
    fn objects_go_to_their_namespace_or_to_cluster() {
        let mut chart = Chart::new("shop").namespace("shop");
        chart.add("w", named::<Widget>("system:w"));
        chart.add("r", named::<Realm>("main"));
        let mut app = App::new().custom_layout(ByNamespace);
        app.add(chart);
        let paths: Vec<String> =
            app.synthesize().unwrap().into_iter().map(|m| m.path.to_string_lossy().into_owned()).collect();
        assert_eq!(paths, ["cluster/realm-main.yaml", "shop/widget-thing-system%3Aw.yaml"]);
    }
}
