use std::path::Path;

use ko_store_omnigraph::{GraphRootError, graph_root};

#[test]
fn graph_root_defaults_to_the_data_directory() {
    let d = Path::new("/var/ko");
    assert_eq!(graph_root(d, None).as_deref(), Ok("/var/ko/graphs"));
    assert_eq!(graph_root(d, Some("  ")).as_deref(), Ok("/var/ko/graphs"));
    assert_eq!(graph_root(d, Some("/mnt/g")).as_deref(), Ok("/mnt/g"));
}

#[test]
fn graph_root_accepts_an_s3_uri_and_refuses_other_schemes() {
    let d = Path::new("/var/ko");
    assert_eq!(
        graph_root(d, Some("s3://bucket/ko/graphs/")).as_deref(),
        Ok("s3://bucket/ko/graphs")
    );
    assert_eq!(
        graph_root(d, Some("s3://bucket")).as_deref(),
        Ok("s3://bucket")
    );
    for bad in ["gs://b/p", "az://b/p", "http://x/y", "file:///tmp/x"] {
        assert!(
            matches!(
                graph_root(d, Some(bad)),
                Err(GraphRootError::UnsupportedScheme(_))
            ),
            "{bad}"
        );
    }
    assert!(matches!(
        graph_root(d, Some("s3:///p")),
        Err(GraphRootError::NoBucket(_))
    ));
}
