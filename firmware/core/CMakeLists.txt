cmake_minimum_required(VERSION 3.16)
set(PROJECT_VER "1.0")
set(PROJECT_VER_NUMBER 1)
include($ENV{IDF_PATH}/tools/cmake/project.cmake)
# One component lock per target (dependencies.lock.esp32c6, .esp32h2): building one chip never rewrites another's
idf_build_set_property(DEPENDENCIES_LOCK "${CMAKE_SOURCE_DIR}/dependencies.lock.${IDF_TARGET}")
project(matterforge_core)

# Same compile-option policy as esp-matter's examples (gnu++17, CHIP config header)
idf_build_set_property(CXX_COMPILE_OPTIONS "-std=gnu++17;-DCHIP_HAVE_CONFIG_H;-Wno-overloaded-virtual" APPEND)
idf_build_set_property(COMPILE_OPTIONS "-Wno-format-nonliteral;-Wno-format-security" APPEND)
