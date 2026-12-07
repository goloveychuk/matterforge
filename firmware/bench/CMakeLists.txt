cmake_minimum_required(VERSION 3.16)
set(PROJECT_VER "1.0")
set(PROJECT_VER_NUMBER 1)
include($ENV{IDF_PATH}/tools/cmake/project.cmake)
project(matterforge_bench)

# Same compile-option policy as esp-matter's examples (gnu++17, CHIP config header)
idf_build_set_property(CXX_COMPILE_OPTIONS "-std=gnu++17;-DCHIP_HAVE_CONFIG_H;-Wno-overloaded-virtual" APPEND)
idf_build_set_property(COMPILE_OPTIONS "-Wno-format-nonliteral;-Wno-format-security" APPEND)

# Experimental LTO: BENCH_LTO=1 (whole program) or BENCH_LTO=matter (esp_matter + main only).
# IDF always links with -fno-lto, which makes the gcc driver drop the LTO linker plugin even when -flto
# follows it, so that flag has to be removed from the executable's link options.
if(DEFINED ENV{BENCH_LTO})
    if("$ENV{BENCH_LTO}" STREQUAL "matter")
        foreach(comp espressif__esp_matter main)
            idf_component_get_property(comp_lib ${comp} COMPONENT_LIB)
            target_compile_options(${comp_lib} PRIVATE -flto=auto -ffat-lto-objects)
        endforeach()
    else()
        idf_build_set_property(COMPILE_OPTIONS "-flto=auto;-ffat-lto-objects" APPEND)
    endif()
    get_target_property(elf_link_options ${CMAKE_PROJECT_NAME}.elf LINK_OPTIONS)
    list(REMOVE_ITEM elf_link_options "-fno-lto")
    set_target_properties(${CMAKE_PROJECT_NAME}.elf PROPERTIES LINK_OPTIONS "${elf_link_options}")
    target_link_options(${CMAKE_PROJECT_NAME}.elf PRIVATE -flto=auto -fuse-linker-plugin -Os)
endif()
