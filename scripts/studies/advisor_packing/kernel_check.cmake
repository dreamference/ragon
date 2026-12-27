
# Appended to the study copy of the engine's CMakeLists.txt.
add_executable(advisor-kernel-check src/core/glm53/kernel_check.cu)
target_include_directories(advisor-kernel-check PRIVATE tests)
target_link_libraries(advisor-kernel-check PRIVATE ragon_core)
