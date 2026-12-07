//! The tools: a tool call in, the facade of the core in the middle, a result out.
//!
//! A tool holds no logic of the core. It reads its arguments ([`crate::params`]),
//! lets the paths among them pass the roots ([`crate::roots`]), awaits the run of
//! the facade those describe, and answers with what `cfc` would write for the same
//! run ([`crate::reply`]). All tools read; none writes anything anywhere.

use crate::connection::Closed;
use crate::params::{self, ConcatParams, CountTokensParams, PlanParams};
use crate::progress::{self, Update, Updates};
use crate::reply::{self, Answer};
use crate::roots::AllowedRoots;
use crate::run;
use crate::schema;
use cfc_core::token_counter::count_tokens_async;
use cfc_core::{CancellationToken, Concat, CoreError};
use cfc_interface::error::Failure;
use cfc_interface::json::{ConcatOutput, PlanOutput, TokensOutput, TOKEN_ENCODING};
use cfc_interface::options::RunOptions;
use cfc_interface::summary;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::model::{
    CallToolResult, Implementation, JsonObject, ProgressNotificationParam, ProgressToken,
    ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{tool, tool_handler, tool_router, RoleServer, ServerHandler};
use std::future::Future;
use std::sync::Arc;

/// The server: the directories it serves, the most a tool answers with, and its
/// tools.
#[derive(Debug)]
pub struct Server {
    roots: AllowedRoots,
    /// The most a document, or the JSON of a plan, may weigh, in bytes.
    max_output: u64,
    /// Whether a call may ask for the changed files, which git is run for.
    git: bool,
    /// Tells when the client is gone.
    closed: Closed,
    /// The tools, as a client lists and calls them: made once, with their schemas.
    tools: ToolRouter<Self>,
}

impl Server {
    /// A server that reads below `roots` and answers with at most `max_output`
    /// bytes of document, for the client `closed` tells the leaving of. With
    /// `git` a call may ask for the changed files, which git is run for; without
    /// it, which is how a server is started unless it is told otherwise, the
    /// server starts no process at all.
    pub fn new(roots: AllowedRoots, max_output: u64, git: bool, closed: Closed) -> Self {
        Self {
            roots,
            max_output,
            git,
            closed,
            tools: Self::tool_router(),
        }
    }

    /// The call of the tool `name` that came with `context`.
    fn call(&self, name: &'static str, context: RequestContext<RoleServer>) -> Call {
        Call {
            name,
            context,
            closed: self.closed.clone(),
            cancel: CancellationToken::new(),
        }
    }

    /// `options` if this server runs what they ask for. A run over the changed
    /// files asks git, which a server that was told not to run it refuses: said
    /// before anything is looked at.
    fn permitted(&self, options: RunOptions) -> Result<RunOptions, Failure> {
        match options.changed.is_some() && !self.git {
            true => Err(Failure::usage(
                "This server does not run git, so it cannot tell which files have changed: \
                 `changed` is available only on a server that was started with --git \
                 (`cfc-mcp --git`), which whoever set the server up decides. Call the tool \
                 without `changed`, `since` and `diff`.",
            )),
            false => Ok(options),
        }
    }

    /// The directories the server serves, as a sentence names them.
    fn roots_in_words(&self) -> String {
        let roots: Vec<String> = self
            .roots
            .paths()
            .map(|root| root.display().to_string())
            .collect();
        roots.join(" or ")
    }

    /// The result of a tool call that ended with `outcome`: its answer, or its
    /// failure with what the caller can do about it.
    fn result(&self, outcome: Result<Answer, Failure>) -> CallToolResult {
        match outcome {
            Ok(answer) => answer.into_result(),
            Err(error) => reply::failure(&error, reply::hint(error.kind, &self.roots_in_words())),
        }
    }
}

/// What a tool call brings along beside its arguments: how it is cancelled, and
/// where the progress of its run goes.
struct Call {
    /// What the tool is called: for the diagnostics.
    name: &'static str,
    context: RequestContext<RoleServer>,
    /// Tells when the client is gone.
    closed: Closed,
    /// Cancels the work of the core this call has started. Cancelled when the
    /// client cancels the request or goes away ([`run::until_done`]).
    cancel: CancellationToken,
}

impl Call {
    /// `concat` with the progress of its run reported, if the client asked for
    /// that (a `progressToken` in its request), and the updates that are to be sent
    /// while the run is awaited.
    fn watched(&self, concat: Concat<'static>) -> (Concat<'static>, Option<Watched>) {
        match self.context.meta.get_progress_token() {
            Some(token) => {
                let (report, updates) = progress::throttled(progress::INTERVAL);
                (concat.on_progress(report), Some(Watched { token, updates }))
            }
            None => (concat, None),
        }
    }

    /// Awaits `work`, a piece of work of the core that is cancelled through the
    /// token of this call, until it is done or the client does not want it any
    /// more, and sends the updates of `watched` to the client meanwhile.
    async fn until_done<T>(
        &self,
        work: impl Future<Output = Result<T, CoreError>>,
        watched: Option<Watched>,
    ) -> Result<T, Failure> {
        let (token, updates) = match watched {
            Some(watched) => (Some(watched.token), Some(watched.updates)),
            None => (None, None),
        };
        let send = |update: Update| self.notify(token.clone(), update);
        // Nobody wants the work any more: the client has cancelled the request
        // (`notifications/cancelled`), or it has closed the connection.
        let cancelled = async {
            tokio::select! {
                () = self.context.ct.cancelled() => {}
                () = self.closed.clone().closed() => {}
            }
        };
        let outcome = run::until_done(work, cancelled, &self.cancel, updates, send).await;
        if matches!(outcome, Err(CoreError::Cancelled)) {
            eprintln!(
                "cfc-mcp: {} (request {}) was cancelled",
                self.name, self.context.id
            );
        }
        Ok(outcome?)
    }

    /// Sends `update` to the client as the progress of the request that carried
    /// `token`. A notification that cannot be sent is missed by nobody: the client
    /// is gone, and the run ends for that reason.
    async fn notify(&self, token: Option<ProgressToken>, update: Update) {
        let Some(token) = token else {
            return;
        };
        let mut notification = ProgressNotificationParam::new(token, update.progress);
        notification.total = update.total;
        notification.message = Some(update.message);
        let _ = self.context.peer.notify_progress(notification).await;
    }
}

/// The progress of a run a client wants to be told about.
struct Watched {
    /// What the client calls the request.
    token: ProgressToken,
    updates: Updates,
}

/// A text that is counted on another thread and handed back afterwards without
/// having been copied.
#[derive(Clone)]
struct SharedText(Arc<String>);

impl AsRef<str> for SharedText {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl SharedText {
    /// The text. Whoever else held it has let go of it when its count has ended.
    fn into_string(self) -> String {
        Arc::try_unwrap(self.0).unwrap_or_else(|shared| String::clone(&shared))
    }
}

#[tool_router]
impl Server {
    /// `plan`: what a run would embed, without generating it.
    #[tool(
        name = "plan",
        title = "Plan a document",
        input_schema = schema::arguments::<PlanParams>(),
        output_schema = schema::result::<PlanOutput>(),
        description = "Lists what a `concat` call with the same arguments would do, without \
            generating the document: every file of the project directory that passes the filters \
            (path, size, whether it would be in the document, and if not why: binary, too_large, \
            link_out_of_project, special_file, ignored, vcs_metadata, deleted, over_budget), and the size the document would have \
            (`estimated_bytes`). Respects .gitignore. With `token_budget` the plan is of the \
            document that fits into that many tokens: it reads the files, says which of them \
            fit and which do not (`over_budget`), and names the tokens (`tokens`) and the exact \
            size of the document. With `changed` (on a server started with \
            --git) only the files git reports as changed (in the working tree, or since a \
            revision: `since`), each with what became of it (`change`). The scan looks at the beginning of each \
            file to tell text from binary; files are read in full only if `content_contains` is \
            set. Call this first: check `estimated_bytes` against the output limit of the \
            server, and narrow the selection (include, extensions, ignore, files) until the \
            document is as small as you need it. The list itself counts against the limit too: \
            a project of very many files has to be narrowed down to be listed. Read-only.",
        annotations(
            title = "Plan a document",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn plan(
        &self,
        arguments: JsonObject,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let call = self.call("plan", context);
        let planned = async {
            let params: PlanParams = params::read(arguments)?;
            let options = self.permitted(params.run_options(&self.roots)?)?;
            let (run, watched) = call.watched(options.to_concat(&call.cancel));
            let plan = call.until_done(run.plan_async(), watched).await?;
            let limit = self.max_output;
            // The list of a large project is as much to write, and to read, as a
            // document.
            run::blocking(move || {
                let files = plan.expected_files()?;
                let listed = PlanOutput::new(&plan, &files);
                Answer::describing(&listed, |list| {
                    // What `concat` would answer with: the document, and a summary
                    // that lists the same files, which is as long as this list.
                    let concat = reply::size_of(plan.estimated_size(), list);
                    let mut text = format!(
                        "{}. A `concat` call with the same arguments would answer with about \
                         {concat} bytes (the document, and the list of its files twice); this \
                         server returns at most {limit}",
                        summary::of_plan(&plan)
                    );
                    if concat > limit {
                        text += ": narrow the selection first";
                    }
                    text
                })?
                .within(limit)
            })
            .await
        };
        self.result(planned.await)
    }

    /// `concat`: the document.
    #[tool(
        name = "concat",
        title = "Concatenate files into a document",
        input_schema = schema::arguments::<ConcatParams>(),
        output_schema = schema::result::<ConcatOutput<'static>>(),
        description = "Concatenates the text files of a project directory into one document for \
            a language model and returns it: the directory tree of the project, then every \
            selected file under its path. The second text block of the result is a JSON summary \
            of the run: the files in the document, the files left out and why, its size, and its \
            token count if `count_tokens` is set. Respects .gitignore, leaves out binary files. \
            With `changed` (on a server started with --git) the document holds only the files \
            that have changed (in the working tree, or since a revision: `since`) and lists the \
            changes; with `diff` it shows their unified diff as well: for a review of the work \
            at hand. \
            With `token_budget` the document is made of the files that fit into that many \
            tokens (cl100k_base), the tree and the changes included: pass what your context \
            has room for, and read in the summary which files were left out (`over_budget`). \
            Fails with the error kind `output_too_large` if the answer (the document and the \
            summary with its list of files) would be larger than the output limit of the server \
            (or `max_output_bytes`): call `plan` with the same arguments first to see the size \
            and to narrow the selection. Read-only: the document is returned, nothing is \
            written to disk.",
        annotations(
            title = "Concatenate files into a document",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn concat(
        &self,
        arguments: JsonObject,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let call = self.call("concat", context);
        let concatenated = async {
            let params: ConcatParams = params::read(arguments)?;
            let mut options = self.permitted(params.run_options(&self.roots)?)?;
            // The caller may ask for less than the server returns, never for more.
            let limit = params
                .max_output_bytes
                .map_or(self.max_output, |bytes| bytes.min(self.max_output));
            // The document alone must fit, which the run can tell before it is
            // built; the answer as a whole is measured when it is made.
            options.max_output = Some(limit);

            let (run, watched) = call.watched(options.to_concat(&call.cancel));
            let output = call.until_done(run.run_async(), watched).await?;
            let (mut document, report) = (output.document, output.report);
            let mut tokens = None;
            // A run with a budget of tokens has counted them: its report has them.
            if params.count_tokens && report.tokens.is_none() {
                let text = SharedText(Arc::new(document));
                let count = count_tokens_async(text.clone(), call.cancel.clone());
                let counted = call.until_done(count, None).await;
                document = text.into_string();
                tokens = Some(counted?);
            }
            // The summary of the run, without the document it is the summary of.
            run::blocking(move || {
                Answer::new(document, &ConcatOutput::new(&report, tokens))?.within(limit)
            })
            .await
        };
        self.result(concatenated.await)
    }

    /// `count_tokens`: the tokens of a text.
    #[tool(
        name = "count_tokens",
        title = "Count tokens",
        input_schema = schema::arguments::<CountTokensParams>(),
        output_schema = schema::result::<TokensOutput>(),
        description = "Counts the tokens of a text in the cl100k_base encoding (the tokenizer of \
            GPT-4 and GPT-3.5; for other models the count is an estimate). To count the tokens \
            of a document of `concat`, set `count_tokens` there instead of passing the document \
            here. Read-only.",
        annotations(
            title = "Count tokens",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn count_tokens(
        &self,
        arguments: JsonObject,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let call = self.call("count_tokens", context);
        let counted = async {
            let params: CountTokensParams = params::read(arguments)?;
            let bytes = params.text.len() as u64;
            let count = count_tokens_async(params.text, call.cancel.clone());
            let tokens = call.until_done(count, None).await?;
            // A few numbers, whatever the text was: nothing a limit has to bound.
            Answer::new(
                format!("{tokens} tokens ({TOKEN_ENCODING}), {bytes} bytes"),
                &TokensOutput::new(None, bytes, tokens),
            )
        };
        self.result(counted.await)
    }
}

#[tool_handler(router = self.tools)]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        let changed = match self.git {
            true => {
                "To review or explain the work at hand, pass `changed` (and `since`, `diff`): \
                 the files that have changed, as git tells them (this server was started with \
                 --git and runs git for that, read-only). "
            }
            false => {
                "This server was not started with --git and runs no program: the argument \
                 `changed` (the files that have changed) is refused. "
            }
        };
        let instructions = format!(
            "cfc (Context File Concatenator) turns the files of a project directory into one \
             document for a language model. Call `plan` first to see which files a document \
             would hold and how large it would be, narrow the selection with its filters, then \
             call `concat` with the same arguments to get the document. `count_tokens` counts \
             the tokens of any text. {changed}The tools only read: nothing is written or \
             changed. \
             This server reads only what lies inside {roots}; a relative `root` is relative to \
             the first of them. An answer of `plan` or `concat` may be at most {limit} bytes: \
             the document or the summary, and the list of the files, which is sent twice.",
            roots = self.roots_in_words(),
            limit = self.max_output
        );
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new("cfc-mcp", env!("CARGO_PKG_VERSION"))
                    .with_title("Context File Concatenator"),
            )
            .with_instructions(instructions)
    }
}
