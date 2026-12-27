//! Search vocabulary for everyday office questions. Rewriting is only for
//! retrieval; an approval draft never proves the amount was approved.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Amount {
    Approved,
    Spent,
    Compare,
}

fn has(s: &str, words: &[&str]) -> bool {
    words.iter().any(|w| s.contains(w))
}

impl Amount {
    pub fn note(self) -> &'static str {
        match self {
            Self::Approved => " 按预算和批复线索查找。审批稿不代表已经获批，请核对正式批复。",
            Self::Spent => " 按实际支出和决算线索查找，请核对金额和单位。",
            Self::Compare => " 请对照预算与实际支出原文，核对年份、版本和单位。",
        }
    }

    /// Rank evidence before result limits apply. Ignore dates here: business
    /// years, amounts and exclusions remain subject to Plan's normal filters.
    pub fn weight(self, subject: &str, hit: &Value) -> Option<usize> {
        let body = hit["text"].as_str()?;
        let name = hit["name"].as_str()?;
        if !(tidy(body).contains(subject) || tidy(name).contains(subject)) {
            return None;
        }
        let either = |words: &[&str]| has(name, words) || has(body, words);
        let provisional = either(&[
            "撤销","草稿","初稿","征求意见","未批准","待审批","未获批","未批复",
            "未通过","尚未","不予","作废","模板","估算","样例","草案","暂定","申请稿",
        ]);
        let approval = either(&["批复","批准","已批","获批","核定","核准","审定"]);
        let review = either(&["审批","审核","定稿"]);
        let budget = either(&["预算","经费","拨款","申报"]);
        let spent = either(&["实际支出","实支","实际花费","实付","实际支付","决算","开支","实际费用"]);
        let score = match self {
            Self::Approved if approval => 1400,
            Self::Approved if review => 950,
            Self::Approved if budget => 400,
            Self::Spent if spent => 1200,
            Self::Compare if spent || approval || budget || review => 700,
            _ => return None,
        };
        Some(if provisional { 0 } else { score })
    }
}

impl Plan {
    pub fn expand_amount(&mut self) {
        if self.files { return }
        let s = if self.year.is_some() { &self.topic } else { &self.question };
        let s = cut(s.trim_end_matches(['？','?','。','呢']), &["请问","麻烦","帮我查一下","我想知道"], true);
        let (intent, subject) = if let Some(t) = ["预算和实际支出相差","预算与实际支出相差","预算和实际支出差","预算与实际支出差","预算和实际支出相差多少","预算与实际支出差多少","预算和实际支出差多少","预算与实际支出相差多少","预算和实际支出","预算与实际支出"].iter().find_map(|w| s.strip_suffix(w)) {
            (Amount::Compare, t)
        } else {
            let stem = cut(s, &["了多少钱","了多少元","了多少","多少钱","是多少","多少","了"], false);
            let stem = cut(stem, &["了"], false);
            if let Some(t) = ["批复金额","批准金额","获批金额","批复","批准","获批","批"].iter().find_map(|w| stem.strip_suffix(w)) {
                (Amount::Approved, cut(t, &["最后","最终","一共"], false))
            } else if let Some(t) = ["实际花费","实际花","最终花","一共花","花费","花"].iter().find_map(|w| stem.strip_suffix(w)) {
                (Amount::Spent, t)
            } else { return }
        };
        let subject = subject.trim_matches('的').trim();
        if !self.question.contains("多少") || subject.chars().count() < 2
            || subject.chars().count() > 64 || !subject.chars().all(|c| c.is_alphanumeric() || matches!(c,' ' | '-' | '_'))
            || has(subject, &["不","未","别","和","与","是否","如果","对比","差额","比较","多","为何","原文","文件","旧版"]) {
            return
        }
        let subject = tidy(subject);
        self.topic = match intent {
            Amount::Approved if !has(&subject, &["预算","经费","拨款"]) => format!("{subject}预算"),
            Amount::Spent => format!("{subject}实际支出"),
            _ => subject.clone(),
        };
        self.parts = store::terms(&subject, true);
        self.amount = Some((intent, subject));
    }
}
