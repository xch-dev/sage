use std::collections::HashMap;

use resvg::usvg::roxmltree::{Document, Node};

/// The cost of an element, and of a byte in its attributes.
const ELEMENT_COST: f32 = 2500.0;
const BYTE_COST: f32 = 32.0;

/// The same for gradients, which are much less work.
const GRADIENT_COST: f32 = 100.0;
const GRADIENT_BYTE_COST: f32 = 1.0;

/// The cost of a text, of a byte in it, and of a byte for each element in it.
const TEXT_COST: f32 = 40_000.0;
const TEXT_BYTE_COST: f32 = 3000.0;
const TEXT_ELEMENT_COST: f32 = 300.0;

/// The cost of a byte in a style sheet, and of a place that a selector is
/// compared with. This is for each element.
const STYLE_BYTE_COST: f32 = 32.0;
const SELECTOR_COST: f32 = 30.0;

/// How many references can lead from one to the next.
const MAX_REFERENCES: usize = 10;

/// What an element adds up to, with everything that it contains or refers to.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Weight {
    elements: f32,
    depth: f32,
    cost: f32,
}

impl Weight {
    fn add(&mut self, other: Self) {
        self.elements += other.elements;
        self.depth = self.depth.max(other.depth);
        self.cost += other.cost;
    }
}

/// Estimates how much work it is to parse an SVG, which is roughly in
/// nanoseconds. Elements are copied wherever they're used, so a small file can
/// become a huge one. Each reference is followed here without copying anything.
///
/// Returns `None` if there's something that can't be estimated.
#[allow(clippy::cast_precision_loss)]
pub(super) fn parsing_cost(document: &Document<'_>) -> Option<f32> {
    let mut ids: HashMap<&str, Vec<usize>> = HashMap::new();

    for node in document.descendants() {
        if let Some(id) = node.attribute("id") {
            ids.entry(id).or_default().push(node.id().get_usize());
        }
    }

    // If an id is there more than once, either could be used, so both count.
    let targets = |id: &str| ids.get(id).into_iter().flatten().copied();

    let mut weights = vec![Weight::default(); document.descendants().count()];

    // This goes backwards, so that children come before their parents. What
    // comes earlier in the file is only known in the next round.
    for _ in 0..MAX_REFERENCES {
        let previous = weights.clone();
        weights.fill(Weight::default());

        for node in document.descendants().rev() {
            let index = node.id().get_usize();
            let mut weight = weights[index];

            if node.is_element() {
                let target = |id: &str| {
                    let mut total = Weight::default();
                    for target in targets(id) {
                        total.add(if target > index {
                            weights[target]
                        } else {
                            previous[target]
                        });
                    }
                    total
                };

                add_element(&mut weight, &node, target)?;
                weights[index] = weight;
            }

            if let Some(parent) = node.parent() {
                weights[parent.id().get_usize()].add(weight);
            }
        }

        if weights == previous {
            let mut total = weights[0];

            for style in document.descendants().filter(is_style) {
                total.cost += style_cost(style.text().unwrap_or_default(), weights[0], |id| {
                    targets(id).map(|target| weights[target].cost).sum()
                })?;
            }

            return Some(total.cost);
        }
    }

    None
}

/// Adds an element to the weight of its children.
#[allow(clippy::cast_precision_loss)]
fn add_element(
    weight: &mut Weight,
    node: &Node<'_, '_>,
    target: impl Fn(&str) -> Weight,
) -> Option<()> {
    let bytes: usize = node.attributes().map(|a| a.value().len()).sum();

    // Many attributes are inherited, and then copied to everything inside.
    weight.elements += 1.0;
    weight.depth += 1.0;
    let bytes = bytes as f32 * weight.elements;

    weight.cost += match node.tag_name().name() {
        "linearGradient" | "radialGradient" | "stop" => GRADIENT_COST + GRADIENT_BYTE_COST * bytes,
        // Text from elsewhere in the file, which browsers don't show anymore,
        // and shapes that are drawn for each point of a path.
        "tref" | "marker" => return None,
        "text" => {
            let texts = node.descendants().filter(Node::is_text);
            let size = texts
                .filter_map(|text| text.text())
                .map(str::len)
                .sum::<usize>() as f32;
            let layout = TEXT_BYTE_COST + size + TEXT_ELEMENT_COST * weight.elements;
            TEXT_COST + BYTE_COST * bytes + size * layout
        }
        _ => ELEMENT_COST + BYTE_COST * bytes,
    };

    for attribute in node.attributes() {
        let value = attribute.value();

        if attribute.name() == "href"
            && let Some(id) = value.trim().strip_prefix('#')
        {
            let used = target(id);
            weight.elements += used.elements;
            weight.depth += used.depth;
            weight.cost += used.cost;
        }

        // Some of these are inherited by everything in the element.
        for id in links(value) {
            weight.cost += target(id).cost * weight.elements;
        }
    }

    Some(())
}

/// The cost of a style sheet for all elements. Selectors are only looked at
/// roughly, so ones that could be misunderstood aren't supported.
#[allow(clippy::cast_precision_loss)]
fn style_cost(style: &str, all: Weight, target_cost: impl Fn(&str) -> f32) -> Option<f32> {
    let hides_brace = |comment: &str| comment.split("*/").next().unwrap_or("").contains('}');

    if style.split("/*").skip(1).any(hides_brace) {
        return None;
    }

    let mut cost = 0.0;

    for rule in style.split('}') {
        let (selectors, _) = rule.rsplit_once('{').unwrap_or((rule, ""));

        // Fonts aren't loaded from here, but they're common, and large.
        if selectors.trim() == "@font-face" {
            continue;
        }

        if rule.contains(['[', '\\']) {
            return None;
        }

        cost += STYLE_BYTE_COST * rule.len() as f32;

        for selector in selectors.split(',') {
            // Each part of `a b c` is compared with all elements around it.
            let parts = selector.split_whitespace().count().max(1);
            cost += SELECTOR_COST * all.depth.powf(parts as f32 - 1.0);
        }

        cost += links(rule).map(&target_cost).sum::<f32>();
    }

    Some(cost * all.elements)
}

/// The ids in every `url(#id)`.
fn links(value: &str) -> impl Iterator<Item = &str> {
    value.split("url(").skip(1).filter_map(|link| {
        let link = link.split(')').next()?;
        let link = link.trim_matches(|c: char| c.is_whitespace() || c == '"' || c == '\'');
        link.strip_prefix('#')
    })
}

fn is_style(node: &Node<'_, '_>) -> bool {
    node.tag_name().name() == "style"
}
