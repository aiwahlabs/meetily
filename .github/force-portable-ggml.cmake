# whisper-rs-sys forwards CMAKE_* variables, so inject this after project().
# Avoid specializing native code for the CI runner; the x64 baseline retains AVX2.
set(GGML_NATIVE OFF CACHE BOOL "Build without host CPU specialization" FORCE)

# cmake-rs replaces the MSVC Release flags with ones that have no optimisation (/Od), which
# made Whisper ~10x slower on Windows. Put /O2 back.
if(MSVC)
  foreach(lang C CXX)
    if(NOT CMAKE_${lang}_FLAGS_RELEASE MATCHES "[-/]O[12x]")
      set(CMAKE_${lang}_FLAGS_RELEASE "${CMAKE_${lang}_FLAGS_RELEASE} -O2 -Ob2 -DNDEBUG" CACHE STRING "Release flags" FORCE)
    endif()
  endforeach()
endif()
