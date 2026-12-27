//! The switches this crate's own tests and measurements set in the environment. Only a build with the
//! `test-host` feature reads them: in the program that ships each answers "off" and its name is not
//! there (`tests/test_docs_index_shipped.py` reads and runs that program).

/// `RAGON_DOCS_TEST_HOST=direct`: the workers run as plain children under `RLIMIT_AS`, without bwrap
/// or a systemd scope, inside whatever scope runs this.
#[inline]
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

/// `RAGON_DOCS_TEST_EMBEDDER=<value>`: the hash embedder stands in for the installed model. `1` is what
/// `ragon-docs index` and `add` read, `hash` what the MCP server reads.
#[inline]
pub fn stand_in_embedder(value: &str) -> bool {
    #[cfg(feature = "test-host")]
    {
        std::env::var("RAGON_DOCS_TEST_EMBEDDER").as_deref() == Ok(value)
    }
    #[cfg(not(feature = "test-host"))]
    {
        let _ = value;
        false
    }
}

/// `RAGON_DOCS_TEST_OCR=fake`: no OCR model is loaded and each page reads as a fixed sentence naming it.
#[inline]
pub fn fake_ocr() -> bool {
    #[cfg(feature = "test-host")]
    {
        std::env::var("RAGON_DOCS_TEST_OCR").as_deref() == Ok("fake")
    }
    #[cfg(not(feature = "test-host"))]
    {
        false
    }
}

/// Whether an index worker's extra arguments ask for the hash embedder, so nothing need be installed.
#[inline]
pub fn worker_stands_in(worker_args: &[String]) -> bool {
    #[cfg(feature = "test-host")]
    {
        worker_args.iter().any(|a| a == "--test-embedder")
    }
    #[cfg(not(feature = "test-host"))]
    {
        let _ = worker_args;
        false
    }
}
