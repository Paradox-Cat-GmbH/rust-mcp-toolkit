use clap::{CommandFactory, Parser, error::ErrorKind};

use crate::cli::{
    CreateArgs, NativeCli, NativeCommand, PaneArgs, PaneOperation, WorktreeArgs, WorktreeOperation,
};

mod argv;
mod validation;

pub(crate) use argv::{
    default_worktree_create_args, default_worktree_destination, pane_opencode_args,
    worktree_list_args,
};
pub(crate) use validation::{validate_arguments, validate_operation};

pub(crate) enum Request {
    Help(String),
    Execute(Vec<String>),
    CreateDefaultWorktree(CreateArgs),
}

pub(crate) fn prepare_request(args: &[String], write_enabled: bool) -> Result<Request, String> {
    if args.is_empty() {
        return Ok(Request::Help(
            NativeCli::command().render_help().to_string(),
        ));
    }
    let native = match NativeCli::try_parse_from(
        std::iter::once("herdr").chain(args.iter().map(String::as_str)),
    ) {
        Ok(native) => native,
        Err(error) if error.kind() == ErrorKind::DisplayHelp => {
            return Ok(Request::Help(error.to_string()));
        }
        Err(error) => return Err(error.to_string()),
    };
    let mutating = validate_operation(&native.command)?;
    if mutating && !write_enabled {
        return Err(
            "mutating commands are disabled by default; restart herdr-mcp with --write".into(),
        );
    }
    match native.command {
        NativeCommand::Worktree(WorktreeArgs {
            command: WorktreeOperation::Create(create),
        }) if create.path.is_none() => Ok(Request::CreateDefaultWorktree(create)),
        NativeCommand::Pane(PaneArgs {
            command: PaneOperation::Opencode(launch),
        }) => Ok(Request::Execute(pane_opencode_args(&launch))),
        _ => Ok(Request::Execute(args.to_vec())),
    }
}
