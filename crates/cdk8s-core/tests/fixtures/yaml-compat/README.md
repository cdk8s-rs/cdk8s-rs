# YAML compatibility with `sigs.k8s.io/yaml`

The reference outputs (`*.sigs-k8s-yaml.jsonl`) are produced by `sigs.k8s.io/yaml` v1.6.0, called
as kubectl calls it: apimachinery's YAML reader (`k8s.io/apimachinery` v0.35.0,
`utilyaml.NewYAMLReader`) splits the stream, then `yaml.YAMLToJSON` converts each document. There is
one JSON line per non-null document, or `ERROR <message>` when the conversion fails. The converter
is a small Go program around these two calls; it is not part of this repository.

- `scalars.yaml`: one case per document: plain scalars as values and as keys, quoted scalars, tags,
  duplicate keys, merge keys, anchors, block scalars, and pairs of keys written differently that are
  one JSON key for Kubernetes (`c000`–`c018`). For `c007` (a float key and a string key), which value
  Kubernetes keeps depends on Go's map order, so its reference line may change when regenerated.
- `renders.yaml`: documents rendered by Helm 4.3.3: Cilium 1.20.6 with its default values (which
  contain `defaultMode: 0400`), and the grafana Deployment of kube-prometheus-stack 96.9.5
  (`defaultMode: 0555`). The generated certificates and keys of the Cilium Secrets have been replaced
  by `cmVkYWN0ZWQ=`.

The tests are in `src/include/compat_tests.rs`: every case must either read exactly as
`sigs.k8s.io/yaml` reads it, or be refused with a problem; the cases refused are listed there, each
with the reason.
