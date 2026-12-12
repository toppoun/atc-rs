"""DBG0-W3 (Windows): m_lldb_gen.py (the DBG0-M launch hook) with the environment it needs on Windows.

An SBLaunchInfo made by a script starts with an empty environment. On Windows the debuggee then has no
PATH and ends with 0xC0000135 (DLL not found). This wrapper adds the target's environment, which is
the adapter's. Everything else is the DBG0-M hook. Needs an LLDB with Python.
    command script import <this file>
    atc-gen-launch <session_dir>
"""
import os
import sys

import lldb

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import m_lldb_gen  # noqa: E402

_LaunchInfo = lldb.SBLaunchInfo


def __lldb_init_module(debugger, internal_dict):
    debugger.HandleCommand("command script add -o -f %s.launch atc-gen-launch" % __name__)


def launch(debugger, command, exe_ctx, result, internal_dict):
    def with_environment(args):
        info = _LaunchInfo(args)
        info.SetEnvironment(debugger.GetSelectedTarget().GetEnvironment(), False)
        return info

    lldb.SBLaunchInfo = with_environment
    try:
        m_lldb_gen.launch(debugger, command, exe_ctx, result, internal_dict)
    finally:
        lldb.SBLaunchInfo = _LaunchInfo
