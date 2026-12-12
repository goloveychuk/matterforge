# Header-only component exporting the locked cross-project ABI (shared/include/mf_abi.h) and the
# generated stdlib fingerprint (shared/mquickjs/generated/mf_stdlib_fingerprint.h).
idf_component_register(INCLUDE_DIRS "../../../../shared/include"
                                    "../../../../shared/mquickjs/generated")
