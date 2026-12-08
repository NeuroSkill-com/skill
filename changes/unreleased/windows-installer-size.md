### Bugfixes

- **Windows installer back to its real size**: 0.1.4-rc.2's installer was 532 MB because it carried 3,433 Windows system DLLs (1.7 GB unpacked) next to the app. The release build could not find the Visual C++ runtime on Visual Studio 18, fell back to `System32`, and the packaging bundled every DLL there. The runtime is now found for any Visual Studio, exactly its five DLLs are staged in a folder of their own, and packaging refuses a runtime folder holding more than a handful of DLLs.
