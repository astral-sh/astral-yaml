#[test]
fn snapshot() {
    insta::assert_snapshot!(crate::check_rejection("kubernetes-examples-archived-openshift-origin-openshift-controller-0d443db5"), @"
       |
    10 |       name: openshift
    11 |   replicas: 1
    12 |   selector:
       |   ^^^^^^^^ duplicate mapping key
    ");
}
