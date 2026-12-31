//! AST → SSA IR lowering pass.
//!
//! The entry point is [`lower`], which accepts a slice of type-checked
//! top-level [`Item`]s and the [`TypeCheckResult`] carrying the per-expression
//! type map, and returns an [`IrProgram`].
//!
//! # Architecture
//!
//! Lowering is driven by a [`FunctionBuilder`] that accumulates blocks and
//! instructions for one function at a time.  The builder owns:
//!
//! * A monotonically increasing `ValueId` counter.
//! * A `BlockId` counter.
//! * A stack of `HashMap<String, ValueId>` environment frames (pushed/popped
//!   around blocks and function bodies).
//! * The partially-built [`IrFunction`].
//!
//! Top-level `let` declarations and the trailing expression of a source file
//! are lowered into a synthetic `__main__` function.  User-defined `fn` items
//! become their own [`IrFunction`]s.  A `portfolio` block evaluates its fields
//! where it is declared; each metric call (`value(Book)`, …) then expands into
//! one stdlib call per leg plus the weighted sum.

use std::collections::HashMap;

use finlang_lexer::Span;
use finlang_parser::ast::{
    BinOpKind, Expr, Item, LegDirection, LiteralKind, PortfolioField, PortfolioLeg, Stmt,
    TypeAnnotation, UnaryOpKind,
};
use finlang_types::portfolio::{Instrument, Metric};
use finlang_types::ty::{annotation_to_fin_type, FinType};
use finlang_types::TypeCheckResult;

use crate::error::LowerError;
use crate::ir::{BasicBlock, BlockId, Inst, IrFunction, IrProgram, IrType, ValueId};

/// Basis points in a rate of 1.0.
const BASIS_POINTS_PER_UNIT: f64 = 10_000.0;

// ── Public entry point ────────────────────────────────────────────────────────

/// Lower a fully type-checked FinLang program to SSA IR.
///
/// The `items` slice must have been produced by `finlang_parser::parse_str` and
/// subsequently verified by `finlang_types::check` with zero errors.  Passing
/// items with type errors may cause `LowerError::MissingTypeInfo` or
/// `LowerError::UnsupportedType` returns, but will never panic.
///
/// # Errors
///
/// Returns `Err` for language constructs that the IR does not support
/// (e.g. `for` loops, list literals) or for internal consistency failures
/// that indicate compiler bugs.
///
/// # Examples
///
/// ```no_run
/// use finlang_ir::lower;
/// use finlang_types::check;
/// use finlang_parser::parse_str;
///
/// let parsed = parse_str("let x: price = 5.0 as price\nx");
/// let types  = check(&parsed.items);
/// let prog   = lower(&parsed.items, &types).unwrap();
/// assert_eq!(prog.functions[0].name, "__main__");
/// ```
pub fn lower(items: &[Item], types: &TypeCheckResult) -> Result<IrProgram, LowerError> {
    let mut prog = IrProgram {
        functions: Vec::new(),
    };
    let mut lowerer = Lowerer {
        types,
        portfolios: HashMap::new(),
    };

    // Separate top-level lets / expr-items (→ __main__) from fn defs.
    let mut main_items: Vec<&Item> = Vec::new();
    let mut other_items: Vec<&Item> = Vec::new();

    for item in items {
        match item {
            Item::FnDef { .. } => other_items.push(item),
            Item::LetDecl { .. } | Item::ExprItem(_, _) | Item::PortfolioDef { .. } => {
                main_items.push(item);
            }
        }
    }

    // Lower user-defined functions first so that
    // __main__ can (in principle) call them.
    for item in &other_items {
        match item {
            Item::FnDef {
                name,
                params,
                return_ty,
                body,
                ..
            } => {
                let fn_ir = lowerer.lower_fn_def(name, params, return_ty, body)?;
                prog.functions.push(fn_ir);
            }
            _ => unreachable!(),
        }
    }

    // Lower __main__ last so it can reference globals.
    // A portfolio alone gives nothing to return.
    if main_items
        .iter()
        .any(|item| !matches!(item, Item::PortfolioDef { .. }))
    {
        let main_fn = lowerer.lower_main(&main_items)?;
        prog.functions.insert(0, main_fn);
    }

    Ok(prog)
}

// ── Type mapping ──────────────────────────────────────────────────────────────

/// Map a [`FinType`] to the IR's flat [`IrType`].
///
/// All financial numeric dimensions collapse to `F64`.  `Int`, `Date`, and
/// `OptionType` become `I64`.  Compound types and error-recovery sentinels
/// are rejected.
pub(crate) fn fintype_to_ir(t: &FinType) -> Result<IrType, LowerError> {
    match t {
        FinType::Price
        | FinType::Rate
        | FinType::Notional
        | FinType::Years
        | FinType::BasisPoints => Ok(IrType::F64),
        // Numeric is the unresolved-literal sentinel; treat defensively as F64.
        FinType::Numeric => Ok(IrType::F64),
        FinType::Int | FinType::Date | FinType::OptionType => Ok(IrType::I64),
        FinType::Bool => Ok(IrType::Bool),
        FinType::List(_) | FinType::Fn(_, _) | FinType::Unknown => {
            Err(LowerError::UnsupportedType(t.clone()))
        }
    }
}

/// Map a parsed [`TypeAnnotation`] to an [`IrType`].
fn annotation_to_ir(ann: &TypeAnnotation) -> Result<IrType, LowerError> {
    fintype_to_ir(&annotation_to_fin_type(ann))
}

// ── Lowerer ───────────────────────────────────────────────────────────────────

/// The evaluated fields of a `portfolio` block.
struct LoweredPortfolio {
    spot: Option<ValueId>,
    vol: Option<ValueId>,
    legs: Vec<LoweredLeg>,
}

/// One leg, with fields resolved against the `market` line.
struct LoweredLeg {
    /// Units held; negative for a short leg.
    quantity: ValueId,
    kind: LoweredInstrument,
}

enum LoweredInstrument {
    Stock,
    Option {
        /// Stdlib discriminant: 0 for a call, 1 for a put.
        opt: i64,
        /// Spot, strike, vol, rate and expiry, in stdlib argument order.
        args: Vec<ValueId>,
    },
}

struct Lowerer<'tcx> {
    types: &'tcx TypeCheckResult,
    /// Portfolios declared so far in `__main__`.
    portfolios: HashMap<String, LoweredPortfolio>,
}

impl<'tcx> Lowerer<'tcx> {
    // ── __main__ ──────────────────────────────────────────────────────────────

    fn lower_main(&mut self, items: &[&Item]) -> Result<IrFunction, LowerError> {
        // Determine the return type from the last ExprItem.
        let ret_fin = items
            .iter()
            .rev()
            .find_map(|it| {
                if let Item::ExprItem(e, sp) = it {
                    self.types.expr_types.get(sp).or_else(|| {
                        // Fall back to expression span itself.
                        self.types.expr_types.get(&e.span())
                    })
                } else {
                    None
                }
            })
            .cloned()
            .unwrap_or(FinType::Numeric);

        let ret_ir = fintype_to_ir(&ret_fin).unwrap_or(IrType::F64);

        let mut builder = FunctionBuilder::new("__main__".to_owned(), vec![], ret_ir);

        let mut last_value: Option<ValueId> = None;

        for item in items {
            match item {
                Item::LetDecl {
                    name, value, span, ..
                } => {
                    let want = Some(self.ir_type_of(*span, None));
                    let vid = self.lower_expr(value, want, &mut builder)?;
                    builder.bind(name.clone(), vid);
                    last_value = Some(vid);
                }
                Item::ExprItem(expr, _) => {
                    let vid = self.lower_expr(expr, None, &mut builder)?;
                    last_value = Some(vid);
                }
                Item::PortfolioDef {
                    name, market, legs, ..
                } => {
                    let lowered = self.lower_portfolio(market, legs, &mut builder)?;
                    self.portfolios.insert(name.clone(), lowered);
                }
                Item::FnDef { .. } => unreachable!(),
            }
        }

        // The last `let` may have a different type from the last expression.
        if let Some(value) = last_value {
            builder.func.return_ty = builder.value_type(value);
        }
        builder.emit(Inst::Return { value: last_value });
        Ok(builder.finish())
    }

    // ── fn def ────────────────────────────────────────────────────────────────

    fn lower_fn_def(
        &mut self,
        name: &str,
        params: &[finlang_parser::ast::Param],
        return_ty: &TypeAnnotation,
        body: &Expr,
    ) -> Result<IrFunction, LowerError> {
        let ret_ir = annotation_to_ir(return_ty)?;

        let mut ir_params: Vec<(String, IrType)> = Vec::new();
        for p in params {
            let pty = annotation_to_ir(&p.ty)?;
            ir_params.push((p.name.clone(), pty));
        }

        let mut builder = FunctionBuilder::new(name.to_owned(), ir_params, ret_ir);

        let val = self.lower_expr(body, Some(ret_ir), &mut builder)?;
        builder.emit(Inst::Return { value: Some(val) });

        Ok(builder.finish())
    }

    // ── portfolio ─────────────────────────────────────────────────────────────

    fn lower_portfolio(
        &mut self,
        market: &[PortfolioField],
        legs: &[PortfolioLeg],
        b: &mut FunctionBuilder,
    ) -> Result<LoweredPortfolio, LowerError> {
        let market = self.lower_fields(market, b)?;
        let mut lowered = Vec::with_capacity(legs.len());
        for leg in legs {
            let mut quantity = self.lower_expr(&leg.size, Some(IrType::F64), b)?;
            if b.value_type(quantity) == IrType::I64 {
                quantity = b.int_to_float(quantity);
            }
            if leg.direction == LegDirection::Short {
                let dst = b.alloc(IrType::F64);
                b.emit(Inst::UnaryOp {
                    dst,
                    op: UnaryOpKind::Neg,
                    operand: quantity,
                });
                quantity = dst;
            }

            let own = self.lower_fields(&leg.at_clauses, b)?;
            let instrument = Instrument::from_name(&leg.instrument)
                .ok_or(LowerError::UnsupportedConstruct("portfolio instrument"))?;
            let option = |opt| -> Result<LoweredInstrument, LowerError> {
                let args = ["spot", "strike", "vol", "rate", "expiry"]
                    .iter()
                    .map(|field| {
                        own.get(field)
                            .or_else(|| market.get(field))
                            .copied()
                            .ok_or_else(|| LowerError::UndefinedVariable((*field).to_owned()))
                    })
                    .collect::<Result<_, _>>()?;
                Ok(LoweredInstrument::Option { opt, args })
            };
            let kind = match instrument {
                Instrument::Stock => LoweredInstrument::Stock,
                Instrument::Call => option(0)?,
                Instrument::Put => option(1)?,
            };
            lowered.push(LoweredLeg { quantity, kind });
        }
        Ok(LoweredPortfolio {
            spot: market.get("spot").copied(),
            vol: market.get("vol").copied(),
            legs: lowered,
        })
    }

    fn lower_fields<'f>(
        &mut self,
        fields: &'f [PortfolioField],
        b: &mut FunctionBuilder,
    ) -> Result<HashMap<&'f str, ValueId>, LowerError> {
        fields
            .iter()
            .map(|f| {
                let value = self.lower_expr(&f.value, Some(IrType::F64), b)?;
                Ok((f.name.as_str(), value))
            })
            .collect()
    }

    /// Expand a metric call into its per-leg pricing calls and weighted sum.
    fn lower_metric(
        &mut self,
        metric: Metric,
        args: &[Expr],
        b: &mut FunctionBuilder,
    ) -> Result<ValueId, LowerError> {
        // Evaluate the confidence before borrowing the portfolio.
        let confidence = args
            .get(1)
            .map(|e| self.lower_expr(e, Some(IrType::F64), b))
            .transpose()?;
        let Some(Expr::Ident(name, _)) = args.first() else {
            return Err(LowerError::UnsupportedConstruct("portfolio metric"));
        };
        let missing = |what: &str| LowerError::UndefinedVariable(format!("{name}.{what}"));
        let book = self
            .portfolios
            .get(name)
            .ok_or_else(|| LowerError::UndefinedVariable(name.clone()))?;

        // VaR is a function of the book's delta.
        let (option_fn, takes_opt) = match metric {
            Metric::Value => ("finlang_black_scholes", true),
            Metric::Delta | Metric::Var => ("finlang_bs_delta", true),
            Metric::Gamma => ("finlang_bs_gamma", false),
            Metric::Vega => ("finlang_bs_vega", false),
            Metric::Theta => ("finlang_bs_theta", true),
            Metric::Rho => ("finlang_bs_rho", true),
        };

        let mut total: Option<ValueId> = None;
        for leg in &book.legs {
            let contribution = match &leg.kind {
                LoweredInstrument::Stock => match metric {
                    Metric::Value => {
                        let spot = book.spot.ok_or_else(|| missing("spot"))?;
                        b.binop(BinOpKind::Mul, leg.quantity, spot)
                    }
                    Metric::Delta | Metric::Var => leg.quantity,
                    // Stock has no other sensitivities.
                    Metric::Gamma | Metric::Vega | Metric::Theta | Metric::Rho => continue,
                },
                LoweredInstrument::Option { opt, args } => {
                    let mut call_args = args.clone();
                    if takes_opt {
                        let dst = b.alloc(IrType::I64);
                        b.emit(Inst::ConstI64 { dst, value: *opt });
                        call_args.push(dst);
                    }
                    let unit = b.call(option_fn, call_args);
                    b.binop(BinOpKind::Mul, leg.quantity, unit)
                }
            };
            total = Some(match total {
                Some(sum) => b.binop(BinOpKind::Add, sum, contribution),
                None => contribution,
            });
        }
        let total = total.unwrap_or_else(|| {
            let dst = b.alloc(IrType::F64);
            b.emit(Inst::ConstF64 { dst, value: 0.0 });
            dst
        });

        match confidence {
            // An empty book has no spot, and nothing at risk.
            Some(confidence) if !book.legs.is_empty() => {
                let spot = book.spot.ok_or_else(|| missing("spot"))?;
                let vol = book.vol.ok_or_else(|| missing("vol"))?;
                Ok(b.call("finlang_delta_var", vec![total, spot, vol, confidence]))
            }
            _ => Ok(total),
        }
    }

    // ── Expression lowering ───────────────────────────────────────────────────

    /// IR type of the node at `span`, using `want` when the checker left it as
    /// an undimensioned `Numeric`.
    fn ir_type_of(&self, span: Span, want: Option<IrType>) -> IrType {
        match self.types.expr_types.get(&span) {
            None | Some(FinType::Numeric) => want.unwrap_or(IrType::F64),
            Some(ft) => fintype_to_ir(ft).or(want.ok_or(())).unwrap_or(IrType::F64),
        }
    }

    /// Return `true` if the checker gave the node at `span` the type `ty`.
    fn has_type(&self, span: Span, ty: &FinType) -> bool {
        self.types.expr_types.get(&span) == Some(ty)
    }

    /// Lower `expr`.  `want` is the machine type the context needs; it decides
    /// whether undimensioned literals such as `100` become floats or integers.
    ///
    /// If `expr` executes a `return`, the current block is left terminated and
    /// the returned `ValueId` is a placeholder that is never used.
    fn lower_expr(
        &mut self,
        expr: &Expr,
        want: Option<IrType>,
        b: &mut FunctionBuilder,
    ) -> Result<ValueId, LowerError> {
        if b.is_terminated() {
            return Ok(b.alloc(want.unwrap_or(IrType::F64)));
        }
        match expr {
            // ── Literals ──────────────────────────────────────────────────────
            Expr::Literal(kind, span) => {
                let literal_ty = self.ir_type_of(*span, want);
                match kind {
                    LiteralKind::Float(f) if literal_ty == IrType::I64 => {
                        if f.fract() != 0.0 {
                            return Err(LowerError::UnsupportedConstruct(
                                "fractional number where an `int` is expected",
                            ));
                        }
                        let dst = b.alloc(IrType::I64);
                        b.emit(Inst::ConstI64 {
                            dst,
                            value: *f as i64,
                        });
                        Ok(dst)
                    }
                    LiteralKind::Int(i) if literal_ty == IrType::F64 => {
                        let dst = b.alloc(IrType::F64);
                        b.emit(Inst::ConstF64 {
                            dst,
                            value: *i as f64,
                        });
                        Ok(dst)
                    }
                    LiteralKind::Float(f) => {
                        let dst = b.alloc(IrType::F64);
                        b.emit(Inst::ConstF64 { dst, value: *f });
                        Ok(dst)
                    }
                    LiteralKind::Int(i) => {
                        let dst = b.alloc(IrType::I64);
                        b.emit(Inst::ConstI64 { dst, value: *i });
                        Ok(dst)
                    }
                    LiteralKind::Bool(bv) => {
                        let dst = b.alloc(IrType::Bool);
                        b.emit(Inst::ConstBool { dst, value: *bv });
                        Ok(dst)
                    }
                    LiteralKind::Call => {
                        // Discriminant 0 per the stdlib ABI.
                        let dst = b.alloc(IrType::I64);
                        b.emit(Inst::ConstI64 { dst, value: 0 }); // Call discriminant
                        Ok(dst)
                    }
                    LiteralKind::Put => {
                        // Discriminant 1 per the stdlib ABI.
                        let dst = b.alloc(IrType::I64);
                        b.emit(Inst::ConstI64 { dst, value: 1 }); // Put discriminant
                        Ok(dst)
                    }
                    LiteralKind::String(_) => {
                        Err(LowerError::UnsupportedConstruct("string literal"))
                    }
                }
            }

            // ── Identifier ────────────────────────────────────────────────────
            Expr::Ident(name, _span) => b
                .lookup(name)
                .ok_or_else(|| LowerError::UndefinedVariable(name.clone())),

            // ── Binary op ─────────────────────────────────────────────────────
            Expr::BinOp { op, lhs, rhs, span } => {
                let result_ty = self.ir_type_of(*span, want);

                // A bare literal operand takes the type of the other operand;
                // two bare literals take the type the context wants.
                let lhs_bare = self.has_type(lhs.span(), &FinType::Numeric);
                let rhs_bare = self.has_type(rhs.span(), &FinType::Numeric);
                let (lhs_want, rhs_want) = match (lhs_bare, rhs_bare) {
                    (true, false) => (Some(self.ir_type_of(rhs.span(), None)), None),
                    (false, true) => (None, Some(self.ir_type_of(lhs.span(), None))),
                    (true, true) if result_ty != IrType::Bool => (Some(result_ty), Some(result_ty)),
                    _ => (None, None),
                };
                let mut lhs_v = self.lower_expr(lhs, lhs_want, b)?;
                let mut rhs_v = self.lower_expr(rhs, rhs_want, b)?;
                match (b.value_type(lhs_v), b.value_type(rhs_v)) {
                    (IrType::I64, IrType::F64) => lhs_v = b.int_to_float(lhs_v),
                    (IrType::F64, IrType::I64) => rhs_v = b.int_to_float(rhs_v),
                    _ => {}
                }

                // Comparison / logical operators produce bool regardless.
                let dst_ty = match op {
                    BinOpKind::Eq
                    | BinOpKind::NotEq
                    | BinOpKind::Lt
                    | BinOpKind::Gt
                    | BinOpKind::LtEq
                    | BinOpKind::GtEq
                    | BinOpKind::And
                    | BinOpKind::Or => IrType::Bool,
                    _ => result_ty,
                };

                let dst = b.alloc(dst_ty);
                b.emit(Inst::BinOp {
                    dst,
                    op: *op,
                    lhs: lhs_v,
                    rhs: rhs_v,
                });
                Ok(dst)
            }

            // ── Unary op ──────────────────────────────────────────────────────
            Expr::UnaryOp {
                op,
                expr: inner,
                span,
            } => {
                let result_ty = self.ir_type_of(*span, want);
                let operand = self.lower_expr(inner, Some(result_ty), b)?;

                let dst_ty = match op {
                    UnaryOpKind::Not => IrType::Bool,
                    UnaryOpKind::Neg => result_ty,
                };

                let dst = b.alloc(dst_ty);
                b.emit(Inst::UnaryOp {
                    dst,
                    op: *op,
                    operand,
                });
                Ok(dst)
            }

            // ── Function call ─────────────────────────────────────────────────
            Expr::Call { name, args, span } => {
                if let Some(&metric) = self.types.metric_calls.get(span) {
                    return self.lower_metric(metric, args, b);
                }
                let mut arg_vals = Vec::with_capacity(args.len());
                for arg in args {
                    let v = self.lower_expr(arg, None, b)?;
                    arg_vals.push(v);
                }

                // Determine return type from type checker.
                let ret_fin = self
                    .types
                    .expr_types
                    .get(span)
                    .cloned()
                    .unwrap_or(FinType::Numeric);
                let ret_ty = fintype_to_ir(&ret_fin).unwrap_or(IrType::F64);

                let dst = b.alloc(ret_ty);
                // Mangle: stdlib functions are prefixed with `finlang_`.
                // User-defined functions keep their name as-is.
                let callee = mangle_callee(name);
                b.emit(Inst::Call {
                    dst: Some(dst),
                    callee,
                    args: arg_vals,
                });
                Ok(dst)
            }

            // ── Cast ──────────────────────────────────────────────────────────
            Expr::Cast {
                expr: inner,
                ty,
                span,
            } => {
                // `5 as int as price` keeps the literal an int; `5 as price`
                // makes it a float directly.
                let want = fintype_to_ir(&annotation_to_fin_type(ty)).ok();
                let mut src_v = self.lower_expr(inner, want, b)?;
                let src_ty = b.value_type(src_v);

                // Basis points and rates share a machine type but differ in
                // scale: 1 bp = 0.0001.  Every other cast only relabels.
                let scale = match annotation_to_fin_type(ty) {
                    FinType::Rate if self.has_type(inner.span(), &FinType::BasisPoints) => {
                        Some(BinOpKind::Div)
                    }
                    FinType::BasisPoints if self.has_type(inner.span(), &FinType::Rate) => {
                        Some(BinOpKind::Mul)
                    }
                    _ => None,
                };
                if let Some(op) = scale {
                    let factor = b.alloc(IrType::F64);
                    b.emit(Inst::ConstF64 {
                        dst: factor,
                        value: BASIS_POINTS_PER_UNIT,
                    });
                    let dst = b.alloc(IrType::F64);
                    b.emit(Inst::BinOp {
                        dst,
                        op,
                        lhs: src_v,
                        rhs: factor,
                    });
                    src_v = dst;
                }

                let target_fin = annotation_to_fin_type(ty);
                let target_ty = fintype_to_ir(&target_fin)?;

                // Use span type if available (handles Numeric resolution).
                let effective_target = self
                    .types
                    .expr_types
                    .get(span)
                    .and_then(|ft| fintype_to_ir(ft).ok())
                    .unwrap_or(target_ty);

                match (src_ty, effective_target) {
                    // Same primitive type: no-op cast (financial dimension change only).
                    (a, b) if a == b => Ok(src_v),
                    (IrType::I64, IrType::F64) => {
                        let dst = b.alloc(IrType::F64);
                        b.emit(Inst::CastIntToFloat { dst, src: src_v });
                        Ok(dst)
                    }
                    (IrType::F64, IrType::I64) => {
                        let dst = b.alloc(IrType::I64);
                        b.emit(Inst::CastFloatToInt { dst, src: src_v });
                        Ok(dst)
                    }
                    // Bool ↔ anything: unsupported (type checker rejects these).
                    _ => Ok(src_v),
                }
            }

            // ── If expression ─────────────────────────────────────────────────
            Expr::If {
                cond,
                then_branch,
                else_branch,
                span,
            } => {
                let else_branch = else_branch
                    .as_ref()
                    .ok_or(LowerError::UnsupportedConstruct(
                        "if without else as expression",
                    ))?;

                let result_ty = self.ir_type_of(*span, want);

                let cond_v = self.lower_expr(cond, None, b)?;
                if b.is_terminated() {
                    return Ok(cond_v);
                }

                // Allocate three new blocks.
                let then_bb = b.new_block();
                let else_bb = b.new_block();
                let join_bb = b.new_block();

                // Terminate current block with conditional branch.
                b.emit(Inst::Branch {
                    cond: cond_v,
                    then_block: then_bb,
                    else_block: else_bb,
                });

                // An arm that executes `return` never reaches the join block,
                // so it contributes neither a jump nor a phi operand.
                let mut incoming = Vec::with_capacity(2);
                for (bb, arm) in [(then_bb, then_branch), (else_bb, else_branch)] {
                    b.switch_to(bb);
                    let val = self.lower_expr(arm, Some(result_ty), b)?;
                    if !b.is_terminated() {
                        incoming.push((val, b.current_block()));
                        b.emit(Inst::Jump { target: join_bb });
                    }
                }

                if incoming.is_empty() {
                    b.remove_block(join_bb);
                    return Ok(b.alloc(result_ty));
                }

                // --- join block with phi ---
                b.switch_to(join_bb);
                let phi_dst = b.alloc(result_ty);
                b.emit(Inst::Phi {
                    dst: phi_dst,
                    incoming,
                });
                Ok(phi_dst)
            }

            // ── Block ─────────────────────────────────────────────────────────
            Expr::Block(stmts, tail, _span) => {
                b.push_scope();
                for stmt in stmts {
                    self.lower_stmt(stmt, b)?;
                    if b.is_terminated() {
                        break; // Nothing after a `return` can run.
                    }
                }
                let result = if let Some(tail_expr) = tail {
                    self.lower_expr(tail_expr, want, b)?
                } else {
                    // Empty block: emit 0.0.
                    let dst = b.alloc(IrType::F64);
                    b.emit(Inst::ConstF64 { dst, value: 0.0 });
                    dst
                };
                b.pop_scope();
                Ok(result)
            }

            // ── Unsupported ───────────────────────────────────────────────────
            Expr::List(_, _) => Err(LowerError::UnsupportedConstruct("list literal")),
            Expr::Index { .. } => Err(LowerError::UnsupportedConstruct("list indexing")),
        }
    }

    // ── Statement lowering ────────────────────────────────────────────────────

    fn lower_stmt(&mut self, stmt: &Stmt, b: &mut FunctionBuilder) -> Result<(), LowerError> {
        match stmt {
            Stmt::Let {
                name, value, span, ..
            } => {
                let want = Some(self.ir_type_of(*span, None));
                let vid = self.lower_expr(value, want, b)?;
                b.bind(name.clone(), vid);
            }
            // As a statement, `if` needs no `else`: its value is discarded.
            Stmt::Expr(expr, _)
                if matches!(
                    &**expr,
                    Expr::If {
                        else_branch: None,
                        ..
                    }
                ) =>
            {
                let Expr::If {
                    cond, then_branch, ..
                } = &**expr
                else {
                    return Ok(());
                };
                let cond_v = self.lower_expr(cond, None, b)?;
                if b.is_terminated() {
                    return Ok(());
                }
                let then_bb = b.new_block();
                let join_bb = b.new_block();
                b.emit(Inst::Branch {
                    cond: cond_v,
                    then_block: then_bb,
                    else_block: join_bb,
                });
                b.switch_to(then_bb);
                self.lower_expr(then_branch, None, b)?;
                b.emit(Inst::Jump { target: join_bb });
                b.switch_to(join_bb);
            }
            Stmt::Expr(expr, _) => {
                self.lower_expr(expr, None, b)?;
            }
            Stmt::Return(maybe_expr, _) => {
                let val = maybe_expr
                    .as_ref()
                    .map(|e| self.lower_expr(e, Some(b.func.return_ty), b))
                    .transpose()?;
                b.emit(Inst::Return { value: val });
            }
            Stmt::For { .. } => {
                return Err(LowerError::UnsupportedConstruct("for loop"));
            }
        }
        Ok(())
    }
}

// ── Callee mangling ───────────────────────────────────────────────────────────

/// Mangle a FinLang callee name to its ABI symbol.
///
/// Stdlib functions (`black_scholes`, `bond_price`, etc.) get the
/// `finlang_` prefix.  User-defined functions keep their original name.
fn mangle_callee(name: &str) -> String {
    use finlang_types::stdlib_sigs::lookup_stdlib;
    if lookup_stdlib(name).is_some() {
        format!("finlang_{name}")
    } else {
        name.to_owned()
    }
}

// ── FunctionBuilder ───────────────────────────────────────────────────────────

/// Incremental builder for a single [`IrFunction`].
///
/// The builder tracks the current basic block, allocates `ValueId`s and
/// `BlockId`s, maintains a lexical environment stack, and finally assembles
/// the finished [`IrFunction`] via [`FunctionBuilder::finish`].
struct FunctionBuilder {
    /// The function being built.
    func: IrFunction,
    /// Counter for `ValueId` allocation.
    next_value: u32,
    /// Counter for `BlockId` allocation.
    next_block: u32,
    /// Index into `func.blocks` for the currently active block.
    current_block_idx: usize,
    /// Lexical environment: stack of `name → ValueId` scopes.
    env: Vec<HashMap<String, ValueId>>,
}

impl FunctionBuilder {
    /// Create a new builder for a function.
    ///
    /// `params` is a list of `(name, ir_type)` pairs.  The builder pre-allocates
    /// a `ValueId` for each parameter and stores them in `IrFunction::params`.
    fn new(name: String, params: Vec<(String, IrType)>, return_ty: IrType) -> Self {
        let entry = BlockId(0);
        let mut func = IrFunction {
            name,
            params: Vec::new(),
            return_ty,
            blocks: vec![BasicBlock {
                id: entry,
                insts: Vec::new(),
            }],
            entry,
            value_types: Vec::new(),
        };

        let mut next_value: u32 = 0;
        let mut env_frame: HashMap<String, ValueId> = HashMap::new();

        for (param_name, param_ty) in params {
            let vid = ValueId(next_value);
            next_value += 1;
            func.value_types.push(param_ty);
            func.params.push((param_name.clone(), vid, param_ty));
            env_frame.insert(param_name, vid);
        }

        Self {
            func,
            next_value,
            next_block: 1,
            current_block_idx: 0,
            env: vec![env_frame],
        }
    }

    /// Allocate a fresh `ValueId` with the given type.
    fn alloc(&mut self, ty: IrType) -> ValueId {
        let vid = ValueId(self.next_value);
        self.next_value += 1;
        self.func.value_types.push(ty);
        vid
    }

    /// Create a new (empty) basic block and return its `BlockId`.
    fn new_block(&mut self) -> BlockId {
        let bid = BlockId(self.next_block);
        self.next_block += 1;
        self.func.blocks.push(BasicBlock {
            id: bid,
            insts: Vec::new(),
        });
        bid
    }

    /// Switch the active block to `bid`.
    fn switch_to(&mut self, bid: BlockId) {
        self.current_block_idx = self
            .func
            .blocks
            .iter()
            .position(|b| b.id == bid)
            .expect("block id must exist");
    }

    /// Return the id of the currently active block.
    fn current_block(&self) -> BlockId {
        self.func.blocks[self.current_block_idx].id
    }

    /// Return `true` once the current block has a terminator.
    fn is_terminated(&self) -> bool {
        self.func.blocks[self.current_block_idx]
            .insts
            .last()
            .is_some_and(Inst::is_terminator)
    }

    /// Drop an unreferenced block, keeping the current block selected.
    fn remove_block(&mut self, bid: BlockId) {
        let current = self.current_block();
        self.func.blocks.retain(|b| b.id != bid);
        self.switch_to(current);
    }

    /// Emit a float binary operation.
    fn binop(&mut self, op: BinOpKind, lhs: ValueId, rhs: ValueId) -> ValueId {
        let dst = self.alloc(IrType::F64);
        self.emit(Inst::BinOp { dst, op, lhs, rhs });
        dst
    }

    /// Emit a call to a float-returning stdlib symbol.
    fn call(&mut self, callee: &str, args: Vec<ValueId>) -> ValueId {
        let dst = self.alloc(IrType::F64);
        self.emit(Inst::Call {
            dst: Some(dst),
            callee: callee.to_owned(),
            args,
        });
        dst
    }

    /// Convert an integer value to a float.
    fn int_to_float(&mut self, src: ValueId) -> ValueId {
        let dst = self.alloc(IrType::F64);
        self.emit(Inst::CastIntToFloat { dst, src });
        dst
    }

    /// Append an instruction to the current block.
    ///
    /// Does nothing if the block already ended in a terminator, because the
    /// instruction could never run.
    fn emit(&mut self, inst: Inst) {
        if self.is_terminated() {
            return;
        }
        self.func.blocks[self.current_block_idx].insts.push(inst);
    }

    /// Bind a name to a value in the innermost scope.
    fn bind(&mut self, name: String, vid: ValueId) {
        if let Some(frame) = self.env.last_mut() {
            frame.insert(name, vid);
        }
    }

    /// Look up a name by walking from the innermost to outermost scope.
    fn lookup(&self, name: &str) -> Option<ValueId> {
        for frame in self.env.iter().rev() {
            if let Some(&vid) = frame.get(name) {
                return Some(vid);
            }
        }
        None
    }

    /// Push a new lexical scope.
    fn push_scope(&mut self) {
        self.env.push(HashMap::new());
    }

    /// Pop the innermost lexical scope.
    fn pop_scope(&mut self) {
        if self.env.len() > 1 {
            self.env.pop();
        }
    }

    /// Return the recorded type of a value.
    ///
    /// # Panics
    ///
    /// Panics if `vid` was not allocated by this builder — this is an
    /// internal compiler invariant.
    fn value_type(&self, vid: ValueId) -> IrType {
        self.func.value_types[vid.0 as usize]
    }

    /// Consume the builder and return the finished [`IrFunction`].
    fn finish(self) -> IrFunction {
        self.func
    }
}
