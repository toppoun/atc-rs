"""Tool locations for the DBG0 reproduction scripts. Override with environment variables."""
import os

GDB = os.environ.get("ATC_DBG0_GDB", r"C:\msys64\ucrt64\bin\gdb.exe")
GXX = os.environ.get("ATC_DBG0_GXX", r"C:\msys64\ucrt64\bin\g++.exe")
CODE = os.environ.get("ATC_DBG0_CODE", os.path.expandvars(r"%LOCALAPPDATA%\Programs\Microsoft VS Code\Code.exe"))
