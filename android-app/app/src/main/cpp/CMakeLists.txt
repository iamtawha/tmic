cmake_minimum_required(VERSION 3.22.1)
project(airmic_native LANGUAGES C CXX)

include(FetchContent)

find_package(oboe REQUIRED CONFIG)

# Fetch and build libopus statically
FetchContent_Declare(
    opus
    GIT_REPOSITORY https://github.com/xiph/opus.git
    GIT_TAG v1.5.2
    GIT_SHALLOW TRUE
)
set(OPUS_BUILD_TESTING OFF CACHE BOOL "" FORCE)
set(OPUS_BUILD_PROGRAMS OFF CACHE BOOL "" FORCE)
set(OPUS_BUILD_SHARED_LIBRARY OFF CACHE BOOL "" FORCE)
FetchContent_MakeAvailable(opus)

add_library(airmic_native SHARED native_audio.cpp)

target_link_libraries(
    airmic_native
    oboe::oboe
    opus
    log
)
