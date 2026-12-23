cmake_minimum_required(VERSION 3.20)

project(pandora-memory-root)

set(CMAKE_MODULE_PATH ${CMAKE_MODULE_PATH} "${CMAKE_CURRENT_SOURCE_DIR}/cmake")

# Has to be called here: ctest only reads the test list of the directory it runs in,
# and without this a run from the top of the build tree finds no tests and exits 0.
enable_testing()

add_subdirectory(crates/pandora-memory)
