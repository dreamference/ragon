//! The switches this crate's own tests and measurements set in the environment. Only a build with the
//! `test-host` feature reads them: in the program that ships each answers "off" and its name is not
//! there (`tests/test_docs_index_shipped.py` reads and runs that program).

/// `RAGON_DOCS_TEST_HOST=direct`: the workers run as plain children under `RLIMIT_AS`, without bwrap
/// or a systemd scope, inside whatever scope runs this.
pub fn direct_host() -> bool {
    #[cfg(feature = "test-host")]
    {
        std::env::var("RAGON_DOCS_TEST_HOST").as_deref() == Ok("direct")
    }
    #[cfg(not(feature = "test-host"))]
    {
        false
    }
}
