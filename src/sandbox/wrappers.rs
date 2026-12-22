//! Find the executable before the command policy masks dynamic arguments.

use super::shell_targets::{ShellWord, is_leading_reserved_word};

pub(super) enum WrapperScope {
    Policy,
    Filesystem,
    /// Follow all known wrappers and keep the executable's position even
    /// when the shell has to expand its name.
    Audit,
}

struct WrapperSpec {
    name: &'static str,
    /// Options whose *next* word is their operand.
    operand_options: &'static [&'static str],
    /// Words the wrapper consumes after its options and before the command it
    /// runs — `timeout`'s duration.
    leading_operands: usize,
    /// The wrapper accepts `NAME=value` assignments before the command.
    accepts_assignments: bool,
}

const WRAPPERS: &[WrapperSpec] = &[
    WrapperSpec {
        name: "env",
        operand_options: &["-u", "--unset", "-C", "--chdir"],
        leading_operands: 0,
        accepts_assignments: true,
    },
    WrapperSpec {
        name: "command",
        operand_options: &[],
        leading_operands: 0,
        accepts_assignments: false,
    },
    WrapperSpec {
        name: "exec",
        operand_options: &["-a"],
        leading_operands: 0,
        accepts_assignments: false,
    },
    WrapperSpec {
        name: "nice",
        operand_options: &["-n", "--adjustment"],
        leading_operands: 0,
        accepts_assignments: false,
    },
    WrapperSpec {
        name: "timeout",
        operand_options: &["-s", "--signal", "-k", "--kill-after"],
        leading_operands: 1,
        accepts_assignments: false,
    },
];

// Containment also checks these wrappers. Unwrapping them in a policy rule
// would change which tool an existing allowance grants.
const FILESYSTEM_WRAPPERS: &[WrapperSpec] = &[
    WrapperSpec {
        name: "sudo",
        operand_options: &[
            "-u",
            "--user",
            "-g",
            "--group",
            "-p",
            "--prompt",
            "-C",
            "--close-from",
            "-D",
            "--chdir",
            "-h",
            "--host",
            "-U",
            "--other-user",
            "-r",
            "--role",
            "-t",
            "--type",
        ],
        leading_operands: 0,
        accepts_assignments: true,
    },
    WrapperSpec {
        name: "nohup",
        operand_options: &[],
        leading_operands: 0,
        accepts_assignments: false,
    },
    WrapperSpec {
        name: "time",
        operand_options: &["-o", "--output", "-f", "--format"],
        leading_operands: 0,
        accepts_assignments: false,
    },
    WrapperSpec {
        name: "xargs",
        operand_options: &[
            "-I",
            "-i",
            "--replace",
            "-n",
            "--max-args",
            "-L",
            "-l",
            "--max-lines",
            "-P",
            "--max-procs",
            "-s",
            "--max-chars",
            "-d",
            "--delimiter",
            "-E",
            "-e",
            "--eof",
            "-a",
            "--arg-file",
            "--process-slot-var",
        ],
        leading_operands: 0,
        accepts_assignments: false,
    },
];

pub(super) fn executable_index(words: &[&ShellWord], scope: WrapperScope) -> Option<usize> {
    let mut index = words
        .iter()
        .position(|word| !word.is_assignment() && !is_leading_reserved_word(word))?;
    let extra = match scope {
        WrapperScope::Policy => &[][..],
        WrapperScope::Filesystem | WrapperScope::Audit => FILESYSTEM_WRAPPERS,
    };
    loop {
        let word = words.get(index)?;
        if matches!(scope, WrapperScope::Audit) && word.dynamic {
            return Some(index);
        }
        let name = word.executable_name()?;
        let Some(wrapper) = WRAPPERS.iter().chain(extra).find(|spec| spec.name == name) else {
            return Some(index);
        };
        index += 1;
        while let Some(word) = words.get(index) {
            let option = word.value.as_str();
            if option == "--" {
                index += 1;
                break;
            }
            if !option.starts_with('-') || (option == "-" && name != "env") {
                break;
            }
            // In lookup mode the operand names a tool to describe.
            if matches!(scope, WrapperScope::Audit)
                && name == "command"
                && option.contains(['v', 'V'])
            {
                return None;
            }
            index += 1 + usize::from(wrapper.operand_options.contains(&option));
        }
        // The option terminator ends option parsing. Assignments still follow
        // it, and env accepts names outside the shell identifier grammar.
        if wrapper.accepts_assignments {
            while let Some(word) = words.get(index) {
                let Some(key) = word.assignment_name() else {
                    break;
                };
                if key.is_empty() || key.contains('/') {
                    break;
                }
                index += 1;
            }
        }
        index += wrapper.leading_operands;
    }
}
