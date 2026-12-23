# whisper.cpp JNI bridge for Android. Based on whisper.cpp
# examples/whisper.android/lib/src/main/jni/whisper/CMakeLists.txt.
#
# Every ABI gets a baseline `libwhisper.so`. ARM ABIs also get one CPU variant:
# - arm64-v8a:   libwhisper_v8fp16_va.so (-march=armv8.2-a+fp16)
# - armeabi-v7a: libwhisper_vfpv4.so     (-mfpu=neon-vfpv4)
# WhisperContext.kt picks the best one at runtime from /proc/cpuinfo.
#
# Unlike the upstream example, ggml is built once per variant (ExternalProject,
# static libraries), so the variant flags also reach ggml-cpu's compute
# kernels. Upstream shares one ggml build between the variants and only flags
# the thin `ggml` registry target.
#
# Everything is built with -O3, Debug included: an unoptimised whisper.cpp is
# too slow to dictate with.

cmake_minimum_required(VERSION 3.22)

project(openwispr_whisper C CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

# The whisper.cpp checkout (git submodule). Gradle passes the absolute path.
set(WHISPER_LIB_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../../../../../../../third_party/whisper.cpp"
    CACHE PATH "whisper.cpp source directory")
get_filename_component(WHISPER_LIB_DIR "${WHISPER_LIB_DIR}" ABSOLUTE)

if (NOT EXISTS "${WHISPER_LIB_DIR}/src/whisper.cpp")
    message(FATAL_ERROR
        "whisper.cpp not found at ${WHISPER_LIB_DIR}. "
        "Run: git submodule update --init third_party/whisper.cpp")
endif ()

# whisper.cpp version, from the WHISPER_VERSION_{MAJOR,MINOR,PATCH} variables
# in its top-level CMakeLists.txt.
file(READ "${WHISPER_LIB_DIR}/CMakeLists.txt" WHISPER_MAIN_CMAKE)
string(REGEX MATCH "set\\(WHISPER_VERSION_MAJOR ([0-9]+)\\)" _ "${WHISPER_MAIN_CMAKE}")
set(_major "${CMAKE_MATCH_1}")
string(REGEX MATCH "set\\(WHISPER_VERSION_MINOR ([0-9]+)\\)" _ "${WHISPER_MAIN_CMAKE}")
set(_minor "${CMAKE_MATCH_1}")
string(REGEX MATCH "set\\(WHISPER_VERSION_PATCH ([0-9]+)\\)" _ "${WHISPER_MAIN_CMAKE}")
set(_patch "${CMAKE_MATCH_1}")
if (_major STREQUAL "" OR _minor STREQUAL "" OR _patch STREQUAL "")
    set(WHISPER_VERSION "unknown")
else ()
    set(WHISPER_VERSION "${_major}.${_minor}.${_patch}")
endif ()
message(STATUS "whisper.cpp version: ${WHISPER_VERSION}")

set(WHISPER_SOURCES
    ${WHISPER_LIB_DIR}/src/whisper.cpp
    ${WHISPER_LIB_DIR}/src/aneforge/whisper-aneforge.cpp
    ${CMAKE_CURRENT_SOURCE_DIR}/jni.c
)

find_library(LOG_LIB log)

include(ExternalProject)

# Builds ggml as static libraries with `flags` added to every compile, and
# defines the imported targets <name>::ggml, <name>::ggml-cpu, <name>::ggml-base.
function(add_ggml name flags)
    set(binary_dir "${CMAKE_CURRENT_BINARY_DIR}/${name}")
    set(lib_ggml "${binary_dir}/ggml/src/libggml.a")
    set(lib_base "${binary_dir}/ggml/src/libggml-base.a")
    set(lib_cpu  "${binary_dir}/ggml/src/libggml-cpu.a")

    # ggml/CMakeLists.txt is a wrapper around ${WHISPER_LIB_DIR}/ggml.
    ExternalProject_Add(${name}_build
        SOURCE_DIR "${CMAKE_CURRENT_SOURCE_DIR}/ggml"
        BINARY_DIR "${binary_dir}"
        PREFIX "${CMAKE_CURRENT_BINARY_DIR}/${name}-prefix"
        CMAKE_CACHE_ARGS
            -DWHISPER_LIB_DIR:PATH=${WHISPER_LIB_DIR}
            -DCMAKE_TOOLCHAIN_FILE:FILEPATH=${CMAKE_TOOLCHAIN_FILE}
            -DCMAKE_MAKE_PROGRAM:FILEPATH=${CMAKE_MAKE_PROGRAM}
            -DANDROID_ABI:STRING=${ANDROID_ABI}
            -DANDROID_PLATFORM:STRING=${ANDROID_PLATFORM}
            -DANDROID_NDK:PATH=${ANDROID_NDK}
            -DANDROID_STL:STRING=${ANDROID_STL}
            -DCMAKE_BUILD_TYPE:STRING=Release
            "-DCMAKE_C_FLAGS_RELEASE:STRING=-O3 -DNDEBUG"
            "-DCMAKE_CXX_FLAGS_RELEASE:STRING=-O3 -DNDEBUG"
            "-DCMAKE_C_FLAGS:STRING=${flags}"
            "-DCMAKE_CXX_FLAGS:STRING=${flags}"
            -DCMAKE_POSITION_INDEPENDENT_CODE:BOOL=ON
            -DBUILD_SHARED_LIBS:BOOL=OFF
            -DGGML_NATIVE:BOOL=OFF
            -DGGML_BACKEND_DL:BOOL=OFF
            -DGGML_OPENMP:BOOL=OFF
            -DGGML_CCACHE:BOOL=OFF
            -DGGML_BUILD_TESTS:BOOL=OFF
            -DGGML_BUILD_EXAMPLES:BOOL=OFF
        BUILD_COMMAND ${CMAKE_COMMAND} --build <BINARY_DIR> --target ggml ggml-base ggml-cpu
        INSTALL_COMMAND ""
        BUILD_BYPRODUCTS ${lib_ggml} ${lib_base} ${lib_cpu}
    )

    add_library(${name}::ggml-base STATIC IMPORTED GLOBAL)
    set_target_properties(${name}::ggml-base PROPERTIES
        IMPORTED_LOCATION ${lib_base}
        INTERFACE_LINK_LIBRARIES "m;dl")
    add_library(${name}::ggml-cpu STATIC IMPORTED GLOBAL)
    set_target_properties(${name}::ggml-cpu PROPERTIES
        IMPORTED_LOCATION ${lib_cpu}
        INTERFACE_LINK_LIBRARIES ${name}::ggml-base)
    add_library(${name}::ggml STATIC IMPORTED GLOBAL)
    set_target_properties(${name}::ggml PROPERTIES
        IMPORTED_LOCATION ${lib_ggml}
        INTERFACE_LINK_LIBRARIES "${name}::ggml-cpu;${name}::ggml-base")
    foreach (lib ggml ggml-base ggml-cpu)
        add_dependencies(${name}::${lib} ${name}_build)
    endforeach ()
endfunction()

# Builds lib<target_name>.so (whisper.cpp + jni.c) with `flags`, on a ggml
# built with the same flags.
function(build_library target_name flags)
    add_ggml(ggml_${target_name} "${flags}")

    add_library(${target_name} SHARED ${WHISPER_SOURCES})

    target_include_directories(${target_name} PRIVATE
        ${WHISPER_LIB_DIR}/include
        ${WHISPER_LIB_DIR}/src
        ${WHISPER_LIB_DIR}/ggml/include
    )
    target_compile_definitions(${target_name} PRIVATE
        GGML_USE_CPU
        WHISPER_VERSION="${WHISPER_VERSION}"
    )

    separate_arguments(flag_list UNIX_COMMAND "${flags}")
    target_compile_options(${target_name} PRIVATE
        ${flag_list}
        -O3
        -fvisibility=hidden -fvisibility-inlines-hidden
        -ffunction-sections -fdata-sections
    )
    target_link_options(${target_name} PRIVATE
        -Wl,--gc-sections
        -Wl,--exclude-libs,ALL
    )

    target_link_libraries(${target_name} PRIVATE
        ggml_${target_name}::ggml
        ggml_${target_name}::ggml-cpu
        ggml_${target_name}::ggml-base
        ${LOG_LIB}
        android
    )
endfunction()

if (ANDROID_ABI STREQUAL "arm64-v8a")
    build_library(whisper_v8fp16_va "-march=armv8.2-a+fp16")
elseif (ANDROID_ABI STREQUAL "armeabi-v7a")
    build_library(whisper_vfpv4 "-mfpu=neon-vfpv4")
endif ()

# Baseline for every ABI: the fallback when the CPU lacks the variant features.
build_library(whisper "")
