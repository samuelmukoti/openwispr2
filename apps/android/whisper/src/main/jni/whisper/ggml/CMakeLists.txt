# Wrapper that builds whisper.cpp's bundled ggml for ../CMakeLists.txt
# (ExternalProject). The bundled copy can't be configured as the top-level
# project: standalone mode needs ggml.pc.in, which whisper.cpp doesn't ship.

cmake_minimum_required(VERSION 3.22)

project(openwispr_ggml C CXX ASM)

if (NOT WHISPER_LIB_DIR)
    message(FATAL_ERROR "WHISPER_LIB_DIR is not set")
endif ()

add_subdirectory("${WHISPER_LIB_DIR}/ggml" ggml)
