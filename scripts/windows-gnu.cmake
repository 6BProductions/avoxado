# ggml drops the archive prefix on Windows, but Rust's GNU linker expects lib*.a.
function(avoxado_mingw_archive_names)
    if(MINGW)
        set_target_properties(ggml ggml-base ggml-cpu PROPERTIES PREFIX "lib")
    endif()
endfunction()

cmake_language(DEFER CALL avoxado_mingw_archive_names)
