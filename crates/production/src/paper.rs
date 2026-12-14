//! The data each Typst template reads: every text already translated and formatted, so
//! the templates hold layout only.

use bakedays::Purpose;
use i18n::{Amsterdam, FluentArgs, Translator};
use orders::{OrderStatus, PaymentMode};
use serde_json::{Value, json};

use crate::needs::{build_name, dough_name, loss_note, need_name, need_note};
use crate::{Error, IngredientNeeds, PickupList, PickupOrder, ProductionList, weight};

fn count(t: &Translator, n: u64) -> String {
    t.decimal(i64::try_from(n).unwrap_or(i64::MAX), 0)
}

fn purpose_label(t: &Translator, purpose: Purpose) -> Result<String, Error> {
    let id = match purpose {
        Purpose::Freezer => "production-extra-freezer",
        Purpose::SumUp => "production-extra-sumup",
        Purpose::Samples => "production-extra-samples",
        Purpose::Spare => "production-extra-spare",
        Purpose::Other => "production-extra-other",
    };
    Ok(t.t(id, None)?)
}

pub(crate) fn production(list: &ProductionList, t: &Translator) -> Result<Value, Error> {
    let mut columns = vec![t.t("production-ordered", None)?];
    for purpose in Purpose::ALL {
        columns.push(purpose_label(t, purpose)?);
    }
    columns.push(t.t("production-to-bake", None)?);

    let row = |ordered: u64, extras: &crate::Extras, to_bake: u64| {
        let mut cells = vec![count(t, ordered)];
        cells.extend(Purpose::ALL.map(|p| count(t, extras.get(p))));
        cells.push(count(t, to_bake));
        cells
    };
    let mut sum = crate::Extras::default();
    let mut ordered = 0;
    let products: Vec<Value> = list
        .products
        .iter()
        .map(|p| {
            ordered += p.ordered;
            for purpose in Purpose::ALL {
                sum.add(purpose, p.extras.get(purpose));
            }
            Ok(json!({ "name": p.label(t)?, "cells": row(p.ordered, &p.extras, p.to_bake()) }))
        })
        .collect::<Result<_, Error>>()?;
    Ok(json!({
        "lang": t.locale().lang(),
        "title": t.t("production-title", None)?,
        "date": t.long_date(list.day.date),
        "labels": {
            "product": t.t("production-product", None)?,
            "columns": columns,
            "sum": t.t("production-sum", None)?,
            "empty": t.t("production-empty", None)?,
        },
        "products": products,
        "sum": row(ordered, &sum, ordered + sum.total()),
    }))
}

fn status_label(t: &Translator, order: &PickupOrder) -> Result<String, Error> {
    let id = match (order.status, order.payment_mode) {
        (OrderStatus::PickedUp, _) => "pickup-list-status-picked-up",
        (OrderStatus::Confirmed, PaymentMode::OnAccount) => "pickup-list-status-on-account",
        (OrderStatus::Confirmed, PaymentMode::Online) => "pickup-list-status-confirmed",
        (OrderStatus::Paid, _) => "pickup-list-status-paid",
        (other, _) => return Err(Error::Corrupt(format!("{other} order on the pickup list"))),
    };
    Ok(t.t(id, None)?)
}

pub(crate) fn pickup(list: &PickupList, t: &Translator) -> Result<Value, Error> {
    let zone = Amsterdam::new();
    let mut slots = Vec::with_capacity(list.slots.len());
    for slot in &list.slots {
        let mut args = FluentArgs::new();
        args.set(
            "range",
            zone.time_range(slot.slot.starts_at, slot.slot.ends_at)?,
        );
        args.set("day", t.short_date(zone.date(slot.slot.starts_at)));
        args.set("location", slot.location.as_str());
        let mut orders = Vec::with_capacity(slot.orders.len());
        for order in &slot.orders {
            let mut lines = Vec::with_capacity(order.lines.len());
            let mut warnings = Vec::new();
            for line in &order.lines {
                lines.push(crate::pickup::line_text(t, line)?);
                warnings.extend(list.checks.warnings(line.product_id, &line.name, t)?);
            }
            let mut entry = json!({
                "number": order.number.to_string(),
                "name": if order.customer_erased {
                    t.t("customer-erased", None)?
                } else {
                    order.customer_name.clone()
                },
                "erased": order.customer_erased,
                "phone": order.customer_phone.as_deref().unwrap_or(""),
                "status": status_label(t, order)?,
                "picked_up": order.picked_up,
                "lines": lines,
            });
            if !warnings.is_empty() {
                entry["warnings"] = json!(warnings);
            }
            if let Some(note) = &order.note {
                let mut args = FluentArgs::new();
                args.set("note", note.clone());
                entry["note"] = Value::String(t.t("pickup-list-note", Some(&args))?);
            }
            orders.push(entry);
        }
        slots.push(json!({
            "heading": t.t("pickup-list-slot", Some(&args))?,
            "orders": orders,
        }));
    }
    Ok(json!({
        "lang": t.locale().lang(),
        "title": t.t("pickup-list-title", None)?,
        "date": t.long_date(list.day.date),
        "labels": {
            "number": t.t("pickup-list-number", None)?,
            "customer": t.t("pickup-list-customer", None)?,
            "items": t.t("pickup-list-items", None)?,
            "status": t.t("pickup-list-status", None)?,
            "done": t.t("pickup-list-done", None)?,
            "empty": t.t("pickup-list-empty", None)?,
        },
        "slots": slots,
    }))
}

pub(crate) fn needs(needs: &IngredientNeeds, t: &Translator) -> Result<Value, Error> {
    let mut ingredients = Vec::with_capacity(needs.ingredients.len());
    for need in &needs.ingredients {
        let mut line = json!({
            "name": need_name(t, need)?,
            "amount": weight(t, need.grams)?,
        });
        if let Some(note) = need_note(t, need)? {
            line["note"] = Value::String(note);
        }
        ingredients.push(line);
    }
    let mut doughs = Vec::with_capacity(needs.doughs.len());
    for dough in &needs.doughs {
        let mut products = Vec::with_capacity(dough.products.len());
        for product in &dough.products {
            let mut args = FluentArgs::new();
            args.set("pieces", count(t, product.pieces));
            args.set("product", product.name.as_str());
            products.push(t.t("needs-dough-product", Some(&args))?);
        }
        doughs.push(json!({
            "name": dough_name(t, dough)?,
            "products": products.join(", "),
            "amount": weight(t, dough.grams.total())?,
            "loss": loss_note(t, dough)?.unwrap_or_default(),
        }));
    }
    let mut builds = Vec::with_capacity(needs.builds.len());
    for build in &needs.builds {
        builds.push(json!({
            "name": build_name(t, build)?,
            "build": weight(t, build.build_g())?,
            "use": weight(t, build.use_g)?,
            "keep": weight(t, build.keep_g())?,
        }));
    }
    let mut missing = Vec::with_capacity(needs.missing.len());
    for product in &needs.missing {
        missing.push(json!({
            "name": product.name,
            "pieces": count(t, product.pieces),
            "reason": t.t(product.reason.message_id(), None)?,
        }));
    }
    let sum = needs.ingredients.iter().map(|need| need.grams).sum();
    Ok(json!({
        "lang": t.locale().lang(),
        "title": t.t("needs-title", None)?,
        "date": t.long_date(needs.day.date),
        "basis": t.t(needs.basis.message_id(), None)?,
        "labels": {
            "ingredient": t.t("needs-ingredient", None)?,
            "amount": t.t("needs-amount", None)?,
            "sum": t.t("needs-sum", None)?,
            "empty": t.t("needs-empty", None)?,
            "doughs": t.t("needs-doughs", None)?,
            "recipe": t.t("needs-recipe", None)?,
            "products": t.t("needs-products", None)?,
            "missing": t.t("needs-missing", None)?,
            "missing_intro": t.t("needs-missing-intro", None)?,
            "product": t.t("needs-product", None)?,
            "pieces": t.t("needs-pieces", None)?,
            "reason": t.t("needs-reason", None)?,
            "builds": t.t("needs-builds", None)?,
            "builds_intro": t.t("needs-builds-intro", None)?,
            "preferment": t.t("needs-build-preferment", None)?,
            "build": t.t("needs-build-build", None)?,
            "use": t.t("needs-build-use", None)?,
            "keep": t.t("needs-build-keep", None)?,
        },
        "ingredients": ingredients,
        "sum": weight(t, sum)?,
        "doughs": doughs,
        "builds": builds,
        "missing": missing,
    }))
}
