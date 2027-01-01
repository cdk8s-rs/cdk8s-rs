// Checks the project's name, and sets `chart_name`, the same name as
// Kubernetes accepts it: `my_app` gives `my-app`.
//
// Only what Cargo or Kubernetes refuses is refused here:
// - Cargo: a name that starts with a digit, or has other ASCII characters;
// - Kubernetes: letters outside a-z, more than 63 characters, a Service whose
//   name does not start with a letter (it starts with the chart's name).
let name = variable::get("project-name");
let chart = name.to_kebab_case();

let valid = chart.len() >= 1 && chart.len() <= 63 && !(name[0] >= '0' && name[0] <= '9');
for c in name {
    valid = valid
        && ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '-' || c == '_');
}
valid = valid && chart[0] >= 'a' && chart[0] <= 'z';

if !valid {
    abort(`"${name}" cannot name the project: Cargo and Kubernetes need a letter first, then letters, digits, "-" or "_", without accents, 63 characters at most`);
}

// The README names the Service: `<chart>-web`. With a chart of more than 59
// characters, that is more than the 63 of Kubernetes, and cdk8s-core would
// shorten it. So shorten the chart instead, and end it with a checksum of the
// whole name: two long names often differ only at the end.
if chart.len() > 59 {
    let sum = 0;
    for c in chart {
        sum = (sum * 31 + c.to_int()) % 0xf00000;
    }
    let start = chart.sub_string(0, 52);
    if start.ends_with("-") {
        start.pop();
    }
    // Always six digits.
    chart = start + "-" + (sum + 0x100000).to_hex();
}
variable::set("chart_name", chart);
