//! Manifest import (feature `include`): YAML documents become typed objects.
#![cfg(all(feature = "include", feature = "k8s-openapi"))]

use cdk8s_core::{App, Chart, Error, Include, Kinds, Layout, LookupError, Resource, untyped};
use k8s_openapi::api::apps::v1::{DaemonSet, Deployment};
use k8s_openapi::api::core::v1::{ConfigMap, Namespace, Service};
use k8s_openapi::api::rbac::v1::ClusterRole;
use k8s_openapi::apiextensions_apiserver::pkg::apis::apiextensions::v1::CustomResourceDefinition;

cdk8s_core::untyped_resource!(
    /// prometheus-operator's `ServiceMonitor`, without a Rust type.
    pub ServiceMonitor, "monitoring.coreos.com/v1", "ServiceMonitor", namespaced
);

fn synth(chart: Chart) -> Result<String, Error> {
    let mut app = App::new().layout(Layout::SingleFile);
    app.add(chart);
    Ok(app.synthesize()?.remove(0).contents)
}

fn problems(chart: Chart) -> Vec<String> {
    match synth(chart) {
        Err(Error::Invalid(problems)) => problems.iter().map(ToString::to_string).collect(),
        other => panic!("expected problems, got {other:?}"),
    }
}

const RENDERED: &str = "\
---
# Source: app/templates/deployment.yaml
apiVersion: apps/v1
kind: Deployment
metadata:
  name: web
  labels: {app: web}
spec:
  replicas: 2
  selector: {matchLabels: {app: web}}
  template:
    metadata: {labels: {app: web}, creationTimestamp: null}
    spec:
      containers:
      - name: web
        image: nginx:1.27
        resources:
          limits: {cpu: 1, memory: 128Mi}
---
apiVersion: v1
kind: Service
metadata:
  name: web
  namespace: edge
spec:
  ports: [{port: 80}]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata:
  name: web-reader
rules: []
---
apiVersion: monitoring.coreos.com/v1
kind: ServiceMonitor
metadata:
  name: web
spec:
  endpoints: [{port: http, interval: 30s}]
";

fn kinds() -> Kinds {
    Kinds::kubernetes().with::<ServiceMonitor>()
}

#[test]
fn documents_become_typed_objects_in_stream_order() {
    let mut chart = Chart::new("shop").namespace("prod");
    let objects = chart.construct("vendor", Include::new(RENDERED, kinds()));

    let paths: Vec<_> = objects.iter().map(|o| (o.path, o.kind, o.name)).collect();
    assert_eq!(
        paths,
        [
            ("shop/vendor/deployment-web", "Deployment", "web"),
            ("shop/vendor/service-edge-web", "Service", "web"),
            ("shop/vendor/cluster-role-web-reader", "ClusterRole", "web-reader"),
            ("shop/vendor/service-monitor-web", "ServiceMonitor", "web"),
        ]
    );

    // Typed access, as for any object.
    let web = objects.get::<Deployment>("web").unwrap();
    assert_eq!(chart.get(&web).spec.replicas, Some(2));
    assert_eq!(chart.get(&web).metadata.namespace.as_deref(), Some("prod"));

    let output = synth(chart).unwrap();
    // A quantity read as a number is written as the string Kubernetes means.
    assert!(output.contains("cpu: \"1\""), "{output}");
    // Nulls are not kept by typed objects.
    assert!(!output.contains("creationTimestamp"), "{output}");
    // The untyped body is kept as read.
    assert!(output.contains("interval: 30s"), "{output}");
}

#[test]
fn namespaces_follow_the_include_then_the_chart() {
    let mut chart = Chart::new("shop").namespace("prod");
    let objects = chart.construct("vendor", Include::new(RENDERED, kinds()).namespace("web"));
    let deployment = objects.get_in::<Deployment>("web", "web").unwrap();
    assert_eq!(deployment.path(), "shop/vendor/deployment-web");
    assert!(objects.get_in::<Service>("edge", "web").is_ok());
    let monitor = objects.get::<ServiceMonitor>("web").unwrap();
    assert_eq!(chart.get(&monitor).0["metadata"]["namespace"], "web");
    let role = objects.get::<ClusterRole>("web-reader").unwrap();
    assert_eq!(chart.get(&role).metadata.namespace, None);

    let output = synth(chart).unwrap();
    assert!(output.contains("namespace: web"));
    assert!(!output.contains("namespace: prod"), "the chart namespace is not used when the Include has one");
}

#[test]
fn lookups_are_typed_and_never_guess() {
    let yaml = "\
apiVersion: v1
kind: ConfigMap
metadata: {name: settings, namespace: a}
---
apiVersion: v1
kind: ConfigMap
metadata: {name: settings, namespace: b}
";
    let mut chart = Chart::new("shop");
    let objects = chart.construct("vendor", Include::new(yaml, Kinds::kubernetes()));

    let error = objects.get::<ConfigMap>("settings").unwrap_err();
    assert_eq!(
        error,
        LookupError::Ambiguous { kind: "ConfigMap", name: "settings".into(), namespaces: vec!["a".into(), "b".into()] }
    );
    assert_eq!(error.to_string(), "ConfigMap settings is in several namespaces (a, b): use get_in");
    assert_eq!(objects.get_in::<ConfigMap>("b", "settings").unwrap().path(), "shop/vendor/config-map-b-settings");
    assert_eq!(
        objects.get_in::<ConfigMap>("c", "settings").unwrap_err().to_string(),
        "no ConfigMap c/settings was imported"
    );
    assert_eq!(objects.get::<Service>("settings").unwrap_err().to_string(), "no Service settings was imported");
    assert_eq!(objects.get_in::<Namespace>("a", "x").unwrap_err(), LookupError::ClusterScoped { kind: "Namespace" });
    assert_eq!(objects.refs::<ConfigMap>().len(), 2);
    assert_eq!(objects.len(), 2);
}

#[test]
fn imported_objects_take_part_in_dependencies_patches_and_policies() {
    let mut chart = Chart::new("shop").namespace("prod");
    let objects = chart.construct("vendor", Include::new(RENDERED, kinds()));
    let web = objects.get::<Deployment>("web").unwrap();
    let service = objects.get_in::<Service>("edge", "web").unwrap();

    chart.depends_on(&service, &web);
    chart.patch(&web, |o| {
        o.set_label("team", "shop");
    });
    for (_, deployment) in chart.iter_mut::<Deployment>() {
        deployment.spec.replicas = Some(3);
    }

    let output = synth(chart).unwrap();
    let deployment = output.find("kind: Deployment").unwrap();
    let svc = output.find("kind: Service").unwrap();
    assert!(deployment < svc, "the Service now comes after the Deployment");
    assert!(output.contains("team: shop"));
    assert!(output.contains("replicas: 3"));
}

#[test]
fn renaming_an_imported_object_is_reported() {
    let mut chart = Chart::new("shop");
    let objects = chart.construct("vendor", Include::new(RENDERED, kinds()));
    let web = objects.get::<Deployment>("web").unwrap();
    chart.get_mut(&web).metadata.name = Some("other".into());
    assert!(problems(chart).iter().any(|p| p.contains("renamed from \"web\" to \"other\"")));
}

#[test]
fn crds_are_untyped_by_default_and_keep_their_numbers() {
    let yaml = "\
apiVersion: apiextensions.k8s.io/v1
kind: CustomResourceDefinition
metadata: {name: widgets.example.com}
spec:
  group: example.com
  names: {kind: Widget, plural: widgets}
  scope: Namespaced
  versions:
  - name: v1
    served: true
    storage: true
    schema:
      openAPIV3Schema:
        type: object
        properties:
          size: {type: integer, minimum: 1, maximum: 31}
";
    let mut chart = Chart::new("crds");
    let objects = chart.construct("vendor", Include::new(yaml, Kinds::kubernetes()));
    assert!(objects.get::<untyped::CustomResourceDefinition>("widgets.example.com").is_ok());
    let output = synth(chart).unwrap();
    assert!(output.contains("maximum: 31\n"), "{output}");

    // Typed on request: the schema bounds become floats, as in the API server (N1).
    let mut chart = Chart::new("crds");
    let kinds = Kinds::kubernetes().replace::<CustomResourceDefinition>();
    let objects = chart.construct("vendor", Include::new(yaml, kinds));
    let crd = objects.get::<CustomResourceDefinition>("widgets.example.com").unwrap();
    assert_eq!(crd.name(), "widgets.example.com");
    let output = synth(chart).unwrap();
    assert!(output.contains("maximum: 31.0"), "{output}");
}

#[test]
fn a_field_the_type_does_not_know_is_a_problem() {
    let yaml = "\
apiVersion: apps/v1
kind: DaemonSet
metadata: {name: agent, namespace: kube-system}
spec:
  selector: {matchLabels: {app: agent}}
  template:
    metadata: {labels: {app: agent}}
    spec: {containers: [{name: agent, image: agent:1}], hostNetwrok: true}
  surge: 1
";
    let mut chart = Chart::new("net");
    let objects = chart.construct("cilium", Include::new(yaml, Kinds::kubernetes()));
    assert!(objects.get::<DaemonSet>("agent").is_err(), "a refused object is not added");
    let problems = problems(chart);
    assert_eq!(problems.len(), 1);
    let (head, tail) = problems[0].split_once(" through ").unwrap();
    assert_eq!(head, "net/cilium: document 1 (line 1): DaemonSet kube-system/agent does not round-trip");
    assert!(tail.ends_with("DaemonSet: spec.surge is dropped by the Rust type; spec.template.spec.hostNetwrok is dropped by the Rust type"), "{tail}");
}

#[test]
fn documents_that_are_not_fixed_objects_are_problems() {
    let yaml = "\
- a sequence
---
kind: ConfigMap
metadata: {name: x}
---
apiVersion: v1
kind: List
items: []
---
apiVersion: v1
kind: ConfigMap
metadata: {generateName: cfg-}
---
apiVersion: v1
kind: ConfigMap
metadata: {}
---
apiVersion: example.com/v1
kind: Widget
metadata: {name: w}
---
apiVersion: apps/v1
kind: Deployment
metadata: {name: bad}
spec: {replicas: many}
";
    let mut chart = Chart::new("app");
    chart.construct("vendor", Include::new(yaml, Kinds::kubernetes()));
    let problems = problems(chart);
    let expected = [
        "app/vendor: document 1 (line 1): is not a mapping, so not a Kubernetes object",
        "app/vendor: document 2 (line 3): has no apiVersion or kind",
        "app/vendor: document 3 (line 6): kind: List is not supported; write its items as separate documents",
        "app/vendor: document 4 (line 10): ConfigMap has generateName but no name; the output needs fixed names: set metadata.name",
        "app/vendor: document 5 (line 14): ConfigMap has no metadata.name",
        "app/vendor: document 6 (line 18): Widget example.com/v1 is not registered in Kinds; register its Rust type, or declare it with untyped_resource!",
    ];
    assert_eq!(&problems[..6], expected);
    assert!(
        problems[6].starts_with("app/vendor: document 7 (line 22): Deployment bad cannot be read as k8s_openapi::"),
        "{}",
        problems[6]
    );
    assert_eq!(problems.len(), 7);
}

#[test]
fn yaml_ambiguities_are_problems_with_lines() {
    let yaml = "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: x}\ndata:\n  on: \"1\"\n  pin: 0123\n  code: 08\n";
    let mut chart = Chart::new("app");
    let objects = chart.construct("vendor", Include::new(yaml, Kinds::kubernetes()));
    assert!(objects.is_empty());
    assert_eq!(
        problems(chart),
        [
            "app/vendor: YAML: line 5: data: the unquoted key \"on\" is \"true\" for Kubernetes (YAML 1.1); quote it to keep it as written",
            "app/vendor: YAML: line 7: data.code: Kubernetes (YAML 1.1) reads this unquoted value as a number, not a string; \
         quote it to keep a string, or write the number in plain decimal",
        ]
    );
}

#[test]
fn integer_keys_are_read_as_kubernetes_reads_them_and_never_collide() {
    // ingress-nginx's tcp-services: ports as keys.
    let ports = "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: tcp}\ndata:\n  53: kube-system/dns:53\n  8080: default/web:80\n";
    let mut chart = Chart::new("app");
    let objects = chart.construct("vendor", Include::new(ports, Kinds::kubernetes()));
    let tcp = objects.get::<ConfigMap>("tcp").unwrap();
    let keys: Vec<&str> = chart.get(&tcp).data.as_ref().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, ["53", "8080"]);
    assert!(synth(chart).unwrap().contains("  \"8080\": default/web:80\n"));

    // Each pair is one key for Kubernetes, which would keep one value.
    for (first, second) in
        [("8080", "\"8080\""), ("'8080'", "8080"), ("0x1F90", "8080"), ("8080.0", "8080"), ("yes", "\"true\"")]
    {
        let yaml = format!(
            "apiVersion: v1\nkind: ConfigMap\nmetadata: {{name: tcp}}\ndata:\n  {first}: default/web:80\n  {second}: default/api:80\n"
        );
        let mut chart = Chart::new("app");
        let objects = chart.construct("vendor", Include::new(&yaml, Kinds::kubernetes()));
        assert!(objects.is_empty());
        let problems = problems(chart);
        assert!(problems.iter().any(|p| p.contains("line 6: duplicate key")), "{first} / {second}: {problems:?}");
        assert!(problems.iter().all(|p| !p.contains("default/")), "{problems:?}");
    }
}

#[test]
fn a_kind_registered_twice_is_a_problem_unless_replaced() {
    cdk8s_core::untyped_resource!(UntypedConfigMap, "v1", "ConfigMap", namespaced);
    let yaml = "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: settings}\n";

    let mut chart = Chart::new("app");
    chart.construct("vendor", Include::new(yaml, Kinds::kubernetes().with::<UntypedConfigMap>()));
    let problems = problems(chart);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].starts_with("app/vendor: ConfigMap v1 is registered twice in Kinds ("), "{}", problems[0]);
    assert!(problems[0].ends_with("UntypedConfigMap); use Kinds::replace to choose one"), "{}", problems[0]);

    let mut chart = Chart::new("app");
    let objects = chart.construct("vendor", Include::new(yaml, Kinds::kubernetes().replace::<UntypedConfigMap>()));
    let settings = objects.get::<UntypedConfigMap>("settings").unwrap();
    assert_eq!(chart.get(&settings).name(), Some("settings"));
    assert!(objects.get::<ConfigMap>("settings").is_err());
    assert!(synth(chart).is_ok());
}

#[test]
fn identity_and_scope_rules_of_the_core_apply() {
    let yaml = "\
apiVersion: v1
kind: ConfigMap
metadata: {name: x}
---
apiVersion: v1
kind: ConfigMap
metadata: {name: x}
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata: {name: r, namespace: oops}
";
    let mut chart = Chart::new("app").namespace("prod");
    chart.construct("vendor", Include::new(yaml, Kinds::kubernetes()));
    let problems = problems(chart);
    assert!(problems.contains(&"app/vendor/config-map-x: duplicate id in this scope".to_owned()), "{problems:?}");
    assert!(
        problems.iter().any(|p| p.contains("ClusterRole is cluster-scoped and cannot have a namespace")),
        "{problems:?}"
    );
}

#[test]
fn untyped_resources_keep_the_body_as_read() {
    let yaml = "apiVersion: monitoring.coreos.com/v1\nkind: ServiceMonitor\nmetadata:\n  name: m\n  annotations: {a: null}\nspec:\n  x: 1.5\n  list: [1, \"2\"]\n";
    let mut chart = Chart::new("app").namespace("prod");
    let objects = chart.construct("vendor", Include::new(yaml, Kinds::new().with::<ServiceMonitor>()));
    let monitor = objects.get::<ServiceMonitor>("m").unwrap();
    assert_eq!(chart.get(&monitor).0["spec"], serde_json::json!({"x": 1.5, "list": [1, "2"]}));
    assert_eq!(
        synth(chart).unwrap(),
        "\
apiVersion: monitoring.coreos.com/v1
kind: ServiceMonitor
metadata:
  annotations:
    a: null
  name: m
  namespace: prod
spec:
  list:
  - 1
  - \"2\"
  x: 1.5
"
    );
}

#[test]
fn the_built_in_kinds_have_no_conflict_and_an_empty_stream_is_fine() {
    let mut chart = Chart::new("app");
    let objects = chart.construct("vendor", Include::new("# nothing\n---\n", Kinds::kubernetes()));
    assert!(objects.is_empty());
    assert!(synth_empty(chart).is_ok());
}

fn synth_empty(chart: Chart) -> Result<(), Error> {
    let mut app = App::new();
    app.add(chart);
    app.synthesize().map(drop)
}

// All or nothing.

fn object_paths(chart: &Chart) -> Vec<String> {
    chart.objects().map(|o| o.path.to_owned()).collect()
}

const GOOD_AND_BAD: &str = "\
apiVersion: v1
kind: ConfigMap
metadata: {name: a}
---
apiVersion: apps/v1
kind: Deployment
metadata: {name: bad}
spec: {replicas: many}
---
apiVersion: v1
kind: ConfigMap
metadata: {name: b}
";

#[test]
fn all_or_nothing_adds_nothing_when_one_document_fails() {
    let mut chart = Chart::new("app").namespace("prod");
    chart.add("existing", ConfigMap::default());
    let before = object_paths(&chart);
    let objects = chart.construct("vendor", Include::new(GOOD_AND_BAD, Kinds::kubernetes()).all_or_nothing());
    assert!(objects.refused() && objects.is_empty());
    assert_eq!(object_paths(&chart), before, "the chart changed");
    let problems = problems(chart);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("document 2 (line 5): Deployment prod/bad cannot be read"), "{problems:?}");

    // Without it, the good documents are added.
    let mut chart = Chart::new("app").namespace("prod");
    let objects = chart.construct("vendor", Include::new(GOOD_AND_BAD, Kinds::kubernetes()));
    assert!(!objects.refused());
    assert_eq!(objects.len(), 2);
}

#[test]
fn all_or_nothing_checks_identities_against_the_chart_and_the_stream() {
    // An object of the chart with the same identity, added elsewhere.
    let mut chart = Chart::new("app").namespace("prod");
    let mut existing = ConfigMap::default();
    existing.metadata.name = Some("a".into());
    chart.add("mine", existing);
    let before = object_paths(&chart);
    let objects = chart.construct(
        "vendor",
        Include::new(GOOD_AND_BAD.split("---").next().unwrap(), Kinds::kubernetes()).all_or_nothing(),
    );
    assert!(objects.refused());
    assert_eq!(object_paths(&chart), before);
    assert_eq!(
        problems(chart),
        ["app/vendor: document 1 (line 1): ConfigMap prod/a is already in the chart, at app/mine"]
    );

    // Twice in the stream.
    let twice = "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: a}\n---\napiVersion: v1\nkind: ConfigMap\nmetadata: {name: a}\n";
    let mut chart = Chart::new("app").namespace("prod");
    assert!(chart.construct("vendor", Include::new(twice, Kinds::kubernetes()).all_or_nothing()).refused());
    assert_eq!(
        problems(chart),
        [
            "app/vendor: document 2 (line 5): ConfigMap prod/a is the same object as document 1 (line 1)",
            "app/vendor: document 2 (line 5): ConfigMap prod/a would take the id config-map-a of document 1 (line 1)",
        ]
    );

    // The same name in two namespaces: two objects.
    let two = "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: a}\n---\napiVersion: v1\nkind: ConfigMap\nmetadata: {name: a, namespace: other}\n";
    let mut chart = Chart::new("app").namespace("prod");
    assert_eq!(chart.construct("vendor", Include::new(two, Kinds::kubernetes()).all_or_nothing()).len(), 2);
    synth(chart).unwrap();
}

/// A construct that adds an object, then imports into its own scope.
struct Mixed(&'static str);

impl cdk8s_core::Construct for Mixed {
    type Output = cdk8s_core::Objects;

    fn build(self, scope: &mut cdk8s_core::Scope<'_>) -> cdk8s_core::Objects {
        let mut own = ConfigMap::default();
        own.metadata.name = Some("own".into());
        scope.add("config-map-a", own);
        Include::new(self.0, Kinds::kubernetes()).all_or_nothing().build(scope)
    }
}

#[test]
fn all_or_nothing_checks_ids_against_the_scope() {
    let mut chart = Chart::new("app").namespace("prod");
    let objects = chart.construct("mixed", Mixed("apiVersion: v1\nkind: ConfigMap\nmetadata: {name: a}\n"));
    assert!(objects.refused());
    assert_eq!(object_paths(&chart), ["app/mixed/config-map-a"]);
    assert_eq!(
        problems(chart),
        [
            "app/mixed: document 1 (line 1): ConfigMap prod/a cannot take the id \"config-map-a\": duplicate id in this scope"
        ]
    );
}

#[test]
fn all_or_nothing_refuses_an_unreadable_stream_and_kinds_conflicts() {
    let mut chart = Chart::new("app");
    assert!(chart.construct("vendor", Include::new("a: [", Kinds::kubernetes()).all_or_nothing()).refused());
    let mut chart = Chart::new("app");
    let kinds = Kinds::kubernetes().with::<untyped::CustomResourceDefinition>().with::<CustomResourceDefinition>();
    let objects =
        chart.construct("vendor", Include::new(GOOD_AND_BAD.split("---").next().unwrap(), kinds).all_or_nothing());
    assert!(objects.refused() && objects.is_empty());
}

#[test]
fn documents_can_be_edited_before_the_import() {
    let yaml = "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: a\n  annotations: {keep: x, drop: y}\n";
    let mut manifests = cdk8s_core::Manifests::parse(yaml).unwrap();
    for document in manifests.iter_mut() {
        assert!(document.remove_annotation("drop"));
        assert!(!document.remove_annotation("drop"));
        assert!(!document.remove_annotation("absent"));
    }
    let mut chart = Chart::new("app");
    let objects = chart.construct("vendor", Include::from_manifests(manifests, Kinds::kubernetes()));
    let a = objects.get::<ConfigMap>("a").unwrap();
    let annotations = chart.get(&a).metadata.annotations.clone().unwrap();
    assert_eq!(annotations.keys().collect::<Vec<_>>(), ["keep"]);
}

#[test]
fn all_or_nothing_refuses_what_cannot_be_registered_before_adding_anything() {
    let long = "a".repeat(254);
    let cases = [
        ("a/b", None, "ConfigMap has the invalid name \"a/b\": it must not contain '/' or '%', nor be '.' or '..'"),
        ("a%2Fb", None, "ConfigMap has the invalid name \"a%2Fb\""),
        ("..", None, "ConfigMap has the invalid name \"..\""),
        (long.as_str(), None, "it must be 1 to 253 characters"),
        ("a", Some("team/prod"), "ConfigMap a has an invalid namespace: it must be a DNS label"),
        ("a", Some("Prod"), "ConfigMap a has an invalid namespace"),
    ];
    for (name, namespace, expected) in cases {
        let namespace = namespace.map(|ns| format!(", namespace: {ns:?}")).unwrap_or_default();
        let yaml = format!(
            "apiVersion: v1\nkind: ConfigMap\nmetadata: {{name: ok}}\n---\napiVersion: v1\nkind: ConfigMap\nmetadata: {{name: {name:?}{namespace}}}\n"
        );
        let mut chart = Chart::new("app").namespace("prod");
        chart.add("existing", ConfigMap::default());
        let before = object_paths(&chart);
        let objects = chart.construct("vendor", Include::new(&yaml, Kinds::kubernetes()).all_or_nothing());
        assert!(objects.refused() && objects.is_empty(), "{name}");
        assert_eq!(object_paths(&chart), before, "{name}: the chart changed");
        let problems = problems(chart);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains(expected), "{problems:?}");
    }
}

#[test]
fn all_or_nothing_refuses_an_invalid_target_namespace_before_adding_anything() {
    let yaml = "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: a}\n---\napiVersion: rbac.authorization.k8s.io/v1\nkind: ClusterRole\nmetadata: {name: r}\nrules: []\n";
    for namespace in ["Team/Prod", "team/prod", "", "-prod", &"a".repeat(64)] {
        let mut chart = Chart::new("app").namespace("prod");
        chart.add("existing", ConfigMap::default());
        let before = object_paths(&chart);
        let objects =
            chart.construct("vendor", Include::new(yaml, Kinds::kubernetes()).namespace(namespace).all_or_nothing());
        assert!(objects.refused() && objects.is_empty(), "{namespace:?}");
        assert_eq!(object_paths(&chart), before, "{namespace:?}: the chart changed");
        // The synthesis fails: no partial output.
        let problems = problems(chart);
        let rule = if namespace.is_empty() {
            "must not be empty: leave it out to use the chart's namespace"
        } else {
            "must be a DNS label (RFC 1123): [a-z0-9-], 63 at most"
        };
        assert_eq!(
            problems,
            [format!("app/vendor: the namespace {namespace:?} given to Include::namespace is invalid: it {rule}")],
            "{namespace:?}"
        );
    }

    // A valid target namespace, and none at all, still import everything.
    for namespace in [Some("team-prod"), None] {
        let mut chart = Chart::new("app").namespace("prod");
        let include = Include::new(yaml, Kinds::kubernetes()).all_or_nothing();
        let include = match namespace {
            Some(namespace) => include.namespace(namespace),
            None => include,
        };
        let objects = chart.construct("vendor", include);
        assert!(!objects.refused(), "{namespace:?}");
        assert_eq!(objects.len(), 2);
        let output = synth(chart).unwrap();
        assert!(output.contains(&format!("  namespace: {}\n", namespace.unwrap_or("prod"))), "{output}");
    }
}

#[test]
fn documents_are_identified_before_the_import_as_the_import_identifies_them() {
    use cdk8s_core::{Identity, Manifests};
    let yaml = "\
apiVersion: v1
kind: Secret
metadata: {name: cert}
---
apiVersion: v1
kind: Secret
metadata: {name: cert, namespace: other}
---
apiVersion: apiextensions.k8s.io/v1
kind: CustomResourceDefinition
metadata: {name: widgets.example.com}
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata: {name: r, namespace: oops}
---
apiVersion: v1
kind: Secret
metadata: {name: x, namespace: 3}
---
apiVersion: v1
kind: Secret
metadata: {name: ''}
---
kind: Secret
metadata: {name: y}
---
apiVersion: v1
kind: Secret
metadata: {generateName: z-}
";
    let manifests = Manifests::parse(yaml).unwrap();
    let documents: Vec<_> = manifests.iter().collect();
    let secret = |ns| Some(Identity::new("v1", "Secret", ns, "cert"));
    // A namespaced document without a namespace takes the default, or none.
    assert_eq!(documents[0].identity(true, Some("prod")), secret(Some("prod")));
    assert_eq!(documents[0].identity(true, None), secret(None));
    // Its own namespace wins.
    assert_eq!(documents[1].identity(true, Some("prod")), secret(Some("other")));
    // Cluster-scoped: no default, and a namespace it sets is kept.
    let crd = documents[2].identity(false, Some("prod")).unwrap();
    assert_eq!(
        crd,
        Identity::new("apiextensions.k8s.io/v1beta1", "CustomResourceDefinition", None, "widgets.example.com")
    );
    assert_eq!(
        (crd.group(), crd.kind(), crd.namespace(), crd.name()),
        ("apiextensions.k8s.io", "CustomResourceDefinition", None, "widgets.example.com")
    );
    assert_eq!(documents[3].identity(false, Some("prod")).unwrap().namespace(), Some("oops"));
    assert_ne!(
        documents[3].identity(false, Some("prod")),
        Some(Identity::new("rbac.authorization.k8s.io/v1", "ClusterRole", None, "r"))
    );
    // Not identifiable: refused by the import too.
    for document in &documents[4..] {
        assert_eq!(document.identity(true, Some("prod")), None, "{document:?}");
    }
    // An empty namespace is no namespace.
    assert_eq!(Identity::new("v1", "Secret", Some(""), "a"), Identity::new("v1", "Secret", None, "a"));
}
