//! proc-macro-error2 的最小本地替代。
//!
//! 上游 2.0.1 用 `pub use proc_macro` 重导出私有 extern crate，触发 E0365
//! 未来兼容告警，且上游未修复。本实现只覆盖 i18n-embed-fl 用到的三个 API：
//! `#[proc_macro_error]`、`abort!`、`emit_error!`。
//!
//! 与上游行为一致的部分：错误经 thread-local 收集，在 `entry_point` 末尾
//! 统一转成 `compile_error!`；`abort!` 立即中止并返回空的 token stream。

extern crate proc_macro;

pub use proc_macro_error_attr2::proc_macro_error;

use std::cell::RefCell;
use std::panic::{catch_unwind, resume_unwind, UnwindSafe};

use proc_macro2::{Literal, Span, TokenStream as TokenStream2};
use quote::{quote, quote_spanned};

/// 诊断级别。Stable 下 Warning 不产生输出（与上游一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Error,
    Warning,
}

/// 一条诊断：消息、主 span、附带的 help/note span。
#[derive(Debug, Clone)]
pub struct Diagnostic {
    level: Level,
    msg: String,
    spans: Vec<Span>,
    helps: Vec<String>,
}

impl Diagnostic {
    /// 用给定 span 构造诊断。
    #[must_use]
    pub fn spanned(span: Span, level: Level, msg: String) -> Self {
        Self {
            level,
            msg,
            spans: vec![span],
            helps: Vec::new(),
        }
    }

    /// 附加一条建议文案（help / note 都走这里）。
    #[must_use]
    pub fn suggestion(mut self, _kind: &str, msg: String) -> Self {
        self.helps.push(msg);
        self
    }

    /// 发出错误并立刻中止当前 proc-macro。
    pub fn abort(self) -> ! {
        self.emit();
        resume_unwind(Box::new(AbortNow));
    }

    /// 收集诊断，不中止执行。
    pub fn emit(self) {
        if self.level == Level::Error {
            ERRORS.with(|errors| errors.borrow_mut().push(self));
        }
    }
}

thread_local! {
    static ERRORS: RefCell<Vec<Diagnostic>> = const { RefCell::new(Vec::new()) };
}

struct AbortNow;

/// proc-macro 入口：收集诊断并统一输出 compile_error!。
///
/// 由 `#[proc_macro_error]` 属性宏生成调用，不是公开 API。
#[doc(hidden)]
pub fn entry_point<F>(f: F, _proc_macro_hack: bool) -> proc_macro::TokenStream
where
    F: FnOnce() -> proc_macro::TokenStream + UnwindSafe,
{
    let caught = catch_unwind(f);
    let errors = ERRORS.with(|errors| errors.replace(Vec::new()));
    let mut tokens = match caught {
        Ok(tokens) => tokens,
        Err(payload) => {
            if payload.is::<AbortNow>() {
                proc_macro::TokenStream::new()
            } else {
                resume_unwind(payload);
            }
        }
    };
    if !errors.is_empty() {
        tokens.extend(diagnostics_to_tokens(&errors));
    }
    tokens
}

fn diagnostics_to_tokens(errors: &[Diagnostic]) -> proc_macro::TokenStream {
    let items: Vec<TokenStream2> = errors
        .iter()
        .map(|diag| {
            let span = diag.spans.first().copied().unwrap_or_else(Span::call_site);
            let mut message = Literal::string(&diag.msg);
            message.set_span(span);
            let helps: Vec<TokenStream2> = diag
                .helps
                .iter()
                .map(|help| {
                    let text = Literal::string(help);
                    quote_spanned!(span=> compile_error!(#text);)
                })
                .collect();
            quote_spanned!(span=> compile_error!(#message); #(#helps)*)
        })
        .collect();
    quote!(#(#items)*).into()
}

/// 宏内部使用的公开桥接（不属于稳定 API）。
#[doc(hidden)]
pub mod __export {
    pub use proc_macro2;

    use proc_macro2::Span;
    use quote::ToTokens;

    /// 把 Span 归一化（用于 autoref 特化）。
    pub trait SpanAsSpan {
        /// 返回自身 span。
        fn as_span(&self) -> Span;
    }

    /// 把实现 ToTokens 的值归一化（用于 autoref 特化）。
    pub trait ToTokensAsSpan {
        /// 返回首个 token 的 span。
        fn as_span(&self) -> Span;
    }

    impl SpanAsSpan for Span {
        fn as_span(&self) -> Span {
            *self
        }
    }

    impl<T: ToTokens> ToTokensAsSpan for &T {
        fn as_span(&self) -> Span {
            let mut tokens = self.to_token_stream().into_iter();
            match tokens.next() {
                Some(token) => token.span(),
                None => Span::call_site(),
            }
        }
    }
}

/// 构造 [`Diagnostic`]。仅覆盖 i18n-embed-fl 使用的形态。
#[macro_export]
macro_rules! diagnostic {
    ($err:expr) => {
        $crate::Diagnostic::from($err)
    };
    ($span:expr, $level:expr, $fmt:expr, $($args:expr),+ ; $($rest:tt)+) => {{
        #[allow(unused_imports)]
        use $crate::__export::{SpanAsSpan, ToTokensAsSpan};
        let span = (&$span).as_span();
        let diag = $crate::Diagnostic::spanned(span, $level, format!($fmt, $($args),+));
        $crate::__pme__suggestions!(diag $($rest)*);
        diag
    }};
    ($span:expr, $level:expr, $msg:expr ; $($rest:tt)+) => {{
        #[allow(unused_imports)]
        use $crate::__export::{SpanAsSpan, ToTokensAsSpan};
        let span = (&$span).as_span();
        let diag = $crate::Diagnostic::spanned(span, $level, $msg.to_string());
        $crate::__pme__suggestions!(diag $($rest)*);
        diag
    }};
    ($span:expr, $level:expr, $fmt:expr, $($args:expr),+) => {{
        #[allow(unused_imports)]
        use $crate::__export::{SpanAsSpan, ToTokensAsSpan};
        let span = (&$span).as_span();
        $crate::Diagnostic::spanned(span, $level, format!($fmt, $($args),+))
    }};
    ($span:expr, $level:expr, $msg:expr) => {{
        #[allow(unused_imports)]
        use $crate::__export::{SpanAsSpan, ToTokensAsSpan};
        let span = (&$span).as_span();
        $crate::Diagnostic::spanned(span, $level, $msg.to_string())
    }};
    ($span:expr, $level:expr, $fmt:expr, $($args:expr),+, ; $($rest:tt)+) => {
        $crate::diagnostic!($span, $level, $fmt, $($args),* ; $($rest)*)
    };
    ($span:expr, $level:expr, $msg:expr, ; $($rest:tt)+) => {
        $crate::diagnostic!($span, $level, $msg ; $($rest)*)
    };
    ($span:expr, $level:expr, $fmt:expr, $($args:expr),+,) => {
        $crate::diagnostic!($span, $level, $fmt, $($args),*)
    };
    ($span:expr, $level:expr, $msg:expr,) => {
        $crate::diagnostic!($span, $level, $msg)
    };
}

/// 解析 `help = "..."` / `note = "..."` 后缀。
#[doc(hidden)]
#[macro_export]
macro_rules! __pme__suggestions {
    ($diag:ident) => {};
    ($diag:ident $kind:ident = $msg:expr) => {
        let $diag = $diag.suggestion(stringify!($kind), $msg.to_string());
    };
    ($diag:ident $kind:ident = $fmt:expr, $($args:expr),+) => {
        let $diag = $diag.suggestion(stringify!($kind), format!($fmt, $($args),*));
    };
    ($diag:ident $kind:ident = $msg:expr ; $($rest:tt)*) => {
        $crate::__pme__suggestions!($diag $kind = $msg);
        $crate::__pme__suggestions!($diag $($rest)*);
    };
    ($diag:ident $kind:ident = $fmt:expr, $($args:expr),+ ; $($rest:tt)*) => {
        $crate::__pme__suggestions!($diag $kind = $fmt, $($args),*);
        $crate::__pme__suggestions!($diag $($rest)*);
    };
    ($diag:ident $kind:ident = $msg:expr,) => {
        $crate::__pme__suggestions!($diag $kind = $msg);
    };
    ($diag:ident $kind:ident = $fmt:expr, $($args:expr),+,) => {
        $crate::__pme__suggestions!($diag $kind = $fmt, $($args)*);
    };
}

/// 立刻报错并中止 proc-macro。
#[macro_export]
macro_rules! abort {
    ($err:expr) => {
        $crate::diagnostic!($err).abort()
    };
    ($span:expr, $($tts:tt)*) => {
        $crate::diagnostic!($span, $crate::Level::Error, $($tts)*).abort()
    };
}

/// 报错但不中止 proc-macro。
#[macro_export]
macro_rules! emit_error {
    ($err:expr) => {
        $crate::diagnostic!($err).emit()
    };
    ($span:expr, $($tts:tt)*) => {{
        let level = $crate::Level::Error;
        $crate::diagnostic!($span, level, $($tts)*).emit()
    }};
}
