//! Which k8s-openapi types can be added to a chart, and the scope they get.
//! The compile errors are in the doctests of `src/resource.rs`.
#![cfg(all(feature = "include", feature = "k8s-openapi"))]

use std::marker::PhantomData;

use cdk8s_core::{App, Chart, Error, Identity, Include, Kinds, Resource};
use k8s_openapi::api::authentication::v1::TokenRequest;
use k8s_openapi::api::autoscaling::v1::Scale;
use k8s_openapi::api::core::v1::{Binding, Pod};
use k8s_openapi::api::policy::v1::Eviction;
use k8s_openapi::api::rbac::v1::ClusterRole;

/// The kinds of `policy/v1` and `autoscaling/v1` declared by hand, the way
/// around the exclusion.
mod declared {
    cdk8s_core::untyped_resource!(pub Eviction, "policy/v1", "Eviction", namespaced);
    cdk8s_core::untyped_resource!(pub Scale, "autoscaling/v1", "Scale", cluster);
}

fn app(charts: impl IntoIterator<Item = Chart>) -> App {
    let mut app = App::new();
    for chart in charts {
        app.add(chart);
    }
    app
}

fn problems(app: &App) -> Vec<String> {
    let Error::Invalid(rendered) = app.render().unwrap_err() else { panic!("expected problems") };
    let Error::Invalid(synthesized) = app.synthesize().unwrap_err() else { panic!("expected problems") };
    assert_eq!(rendered, synthesized);
    rendered.iter().map(ToString::to_string).collect()
}

/// Checks the identity and the file of every object, and that `render` and
/// `synthesize` agree: same files, same order, same namespace and name.
fn assert_output(app: &App, expected: &[(Identity, &str)]) {
    let rendered = app.render().unwrap();
    let found: Vec<_> = rendered.iter().map(|o| (o.identity(), o.file().to_str().unwrap())).collect();
    assert_eq!(found, expected);

    let mut manifests = app.synthesize().unwrap();
    assert_eq!(manifests.len(), rendered.len());
    for object in &rendered {
        let at = manifests.iter().position(|m| m.path == object.file()).expect("synthesize writes the same files");
        let contents = manifests.remove(at).contents;
        let identity = object.identity();
        assert!(contents.contains(&format!("kind: {}\n", identity.kind())), "{contents}");
        assert!(contents.contains(&format!("  name: {}\n", identity.name())), "{contents}");
        match identity.namespace() {
            Some(namespace) => assert!(contents.contains(&format!("  namespace: {namespace}\n")), "{contents}"),
            None => assert!(!contents.contains("namespace:"), "{contents}"),
        }
    }
}

/// Whether a type implements `Resource`: the inherent constant exists only
/// for those that do, and is preferred to the trait's.
struct Implements<T>(PhantomData<T>);
trait NotAResource {
    const RESOURCE: bool = false;
}
impl<T> NotAResource for Implements<T> {}
impl<T: Resource> Implements<T> {
    const RESOURCE: bool = true;
}

#[test]
fn subresources_are_not_resources() {
    let found = [
        ("Eviction", Implements::<Eviction>::RESOURCE),
        ("TokenRequest", Implements::<TokenRequest>::RESOURCE),
        ("Scale", Implements::<Scale>::RESOURCE),
        ("Pod", Implements::<Pod>::RESOURCE),
        ("Binding", Implements::<Binding>::RESOURCE),
        ("ClusterRole", Implements::<ClusterRole>::RESOURCE),
    ];
    assert_eq!(
        found,
        [
            ("Eviction", false),
            ("TokenRequest", false),
            ("Scale", false),
            ("Pod", true),
            ("Binding", true),
            ("ClusterRole", true),
        ]
    );
}

#[test]
fn ordinary_kinds_keep_their_scope() {
    let mut chart = Chart::new("shop").namespace("prod");
    let pod = chart.add("pod", Pod::default());
    // Also served as `pods/binding`, but an object of its own.
    let binding = chart.add("binding", Binding::default());
    let role = chart.add("role", ClusterRole::default());
    assert_eq!(pod.namespace(), Some("prod"));
    assert_eq!(binding.namespace(), Some("prod"));
    assert_eq!(role.namespace(), None);

    assert_output(
        &app([chart]),
        &[
            (Identity::new("v1", "Pod", Some("prod"), "shop-pod"), "shop/pod-shop-pod.yaml"),
            (Identity::new("v1", "Binding", Some("prod"), "shop-binding"), "shop/binding-shop-binding.yaml"),
            (
                Identity::new("rbac.authorization.k8s.io/v1", "ClusterRole", None, "shop-role"),
                "shop/cluster-role-shop-role.yaml",
            ),
        ],
    );
}

#[test]
fn a_namespace_is_accepted_on_ordinary_namespaced_kinds_only() {
    let mut chart = Chart::new("shop").namespace("prod");
    let mut pod = Pod::default();
    pod.metadata.namespace = Some("other".into());
    let mut binding = Binding::default();
    binding.metadata.namespace = Some("other".into());
    chart.add("pod", pod);
    chart.add("binding", binding);
    assert_output(
        &app([chart]),
        &[
            (Identity::new("v1", "Pod", Some("other"), "shop-pod"), "shop/pod-shop-pod.yaml"),
            (Identity::new("v1", "Binding", Some("other"), "shop-binding"), "shop/binding-shop-binding.yaml"),
        ],
    );

    let mut chart = Chart::new("shop");
    let mut role = ClusterRole::default();
    role.metadata.namespace = Some("other".into());
    chart.add("role", role);
    assert_eq!(problems(&app([chart])), ["shop/role: ClusterRole is cluster-scoped and cannot have a namespace"]);
}

// The `Eviction` of `lifecycle.k8s.io` only shares its name with the
// subresource of `policy/v1`: it is an object of its own.
k8s_openapi::k8s_if_ge_1_37! {
    #[test]
    fn the_eviction_of_lifecycle_is_an_ordinary_namespaced_kind() {
        use k8s_openapi::api::lifecycle::v1alpha1;

        const { assert!(<v1alpha1::Eviction as Resource>::NAMESPACED) };
        let mut chart = Chart::new("shop").namespace("prod");
        let eviction = chart.add("web", v1alpha1::Eviction::default());
        assert_eq!(eviction.namespace(), Some("prod"));
        assert_output(
            &app([chart]),
            &[(
                Identity::new("lifecycle.k8s.io/v1alpha1", "Eviction", Some("prod"), "shop-web"),
                "shop/eviction-shop-web.yaml",
            )],
        );
    }
}

#[test]
fn an_import_refuses_subresources_as_unregistered() {
    for (api_version, kind) in
        [("policy/v1", "Eviction"), ("authentication.k8s.io/v1", "TokenRequest"), ("autoscaling/v1", "Scale")]
    {
        for metadata in ["{name: web}", "{name: web, namespace: prod}"] {
            let yaml = format!("apiVersion: {api_version}\nkind: {kind}\nmetadata: {metadata}\n");
            let mut chart = Chart::new("shop").namespace("prod");
            chart.construct("vendor", Include::new(yaml, Kinds::kubernetes()));
            assert_eq!(
                problems(&app([chart])),
                [format!(
                    "shop/vendor: document 1 (line 1): {kind} {api_version} is not registered in Kinds; \
                     register its Rust type, or declare it with untyped_resource!"
                )]
            );
        }
    }

    // The same document, of an ordinary kind.
    let mut chart = Chart::new("shop").namespace("prod");
    let yaml = "apiVersion: policy/v1\nkind: PodDisruptionBudget\nmetadata: {name: web}\n";
    chart.construct("vendor", Include::new(yaml, Kinds::kubernetes()));
    assert_output(
        &app([chart]),
        &[(
            Identity::new("policy/v1", "PodDisruptionBudget", Some("prod"), "web"),
            "shop/pod-disruption-budget-web.yaml",
        )],
    );
}

#[test]
fn a_declared_subresource_has_the_scope_it_was_given() {
    let chart = |name: &str, namespace: &str| {
        let mut chart = Chart::new(name).namespace(namespace);
        let mut eviction = declared::Eviction::default();
        eviction.set_name("web".into());
        assert_eq!(chart.add("web", eviction).namespace(), Some(namespace));
        chart
    };
    // One name in two namespaces: two objects.
    assert_output(
        &app([chart("a", "blue"), chart("b", "green")]),
        &[
            (Identity::new("policy/v1", "Eviction", Some("blue"), "web"), "a/eviction-web.yaml"),
            (Identity::new("policy/v1", "Eviction", Some("green"), "web"), "b/eviction-web.yaml"),
        ],
    );
    // In one namespace: the same object twice.
    assert_eq!(
        problems(&app([chart("a", "blue"), chart("b", "blue")])),
        ["b/web: Eviction \"web\" is already defined by a/web"]
    );

    // An import takes the namespace of the chart too, and `cluster` is kept.
    let yaml = "apiVersion: policy/v1\nkind: Eviction\nmetadata: {name: web}\n---\n\
                apiVersion: autoscaling/v1\nkind: Scale\nmetadata: {name: web}\n";
    let mut chart = Chart::new("shop").namespace("prod");
    let kinds = Kinds::kubernetes().with::<declared::Eviction>().with::<declared::Scale>();
    chart.construct("vendor", Include::new(yaml, kinds));
    assert_output(
        &app([chart]),
        &[
            (Identity::new("policy/v1", "Eviction", Some("prod"), "web"), "shop/eviction-web.yaml"),
            (Identity::new("autoscaling/v1", "Scale", None, "web"), "shop/scale-web.yaml"),
        ],
    );
}
