#!/usr/bin/env bash
# Creates the Stripe objects QR Cardápio sells with, through the Stripe CLI (which holds the login).
#
#   deploy/stripe/stripe_setup.sh sandbox http://127.0.0.1:8080   # the CLI's active sandbox
#   deploy/stripe/stripe_setup.sh live    https://qrcardapio.com.br
#
# Reads deploy/stripe/stripe.<mode>.json first and never creates again an object recorded there.
#   product   one product per offer (QR Menu), metadata app=qrcardapio
#   prices    one recurring BRL price per billing cycle, amounts from the commercial catalog quote
#             (the server re-checks every paid amount against the contract snapshot)
#   links     one payment link per cycle; the server appends client_reference_id=<checkout reference>
#   portal    customer portal configuration (cancel at period end, card update, invoices) + login page
#   webhook   <site>/webhooks/stripe with the event list the server handles (live and sandbox)
#
# Ids go to deploy/stripe/stripe.<mode>.json. The webhook signing secret is the only secret: it is
# never printed and is written to ~/.config/qrcardapio/stripe-webhook-secret.<mode> (mode 600).
set -euo pipefail
MODE=${1:?sandbox or live}
SITE=${2:?the site address, without a trailing slash}
cd "$(dirname "$0")"
FILE="stripe.$MODE.json"
SECRET_DIR=${QRC_SECRET_DIR:-$HOME/.config/qrcardapio}
LIVE=()
[ "$MODE" = live ] && LIVE=(--live)
API_VERSION=2026-11-18.endive
# Copy of the catalog quote (contracts/commercial, QR Menu v1: 2990/month; 5% and 10% off for 6
# and 12 months). The server refuses to start in Payment Links mode when an amount in the
# generated stripe.<mode>.json differs from domain::commercial::catalog().entry_quote(cycle).
CYCLES=(monthly:1:2990 semiannual:6:17043 annual:12:32292)
LEGAL=https://qrcardapio.com.br

call() { # call <idempotency key> <path> <-d args...>; prints the JSON object
  local key=$1 path=$2; shift 2
  stripe post "$path" "${LIVE[@]}" --confirm -i "$key" "$@" 2>/dev/null | sed -n '/^{/,$p'
}
need() { jq -er "$1" <<<"$2" || { echo "Stripe refused: $(jq -c '.error // .' <<<"$2")" >&2; exit 1; }; }
state=$([ -s "$FILE" ] && cat "$FILE" || echo '{}')
have() { jq -e --arg k "$1" '.[$k] // "" | length > 0' <<<"$state" >/dev/null; }
get() { jq -r --arg k "$1" '.[$k] // ""' <<<"$state"; }
put() { state=$(jq --arg k "$1" --arg v "$2" '.[$k] = $v' <<<"$state"); }
save() {
  state=$(jq --arg mode "$MODE" --arg site "$SITE" --arg v "$API_VERSION" \
    '.mode = $mode | .site = $site | .api_version = $v | .currency = "brl" | .offer = "menu" | .catalog_version = 1' <<<"$state")
  printf '%s\n' "$state" > "$FILE"
}
RUN=${QRC_SETUP_RUN:-v1}
IMAGE=()
[[ $SITE == https://* ]] && IMAGE=(-d "images[0]=$SITE/static/images/og-pt-BR.png")

if ! have product; then
  product=$(call "qrc-setup-$MODE-product-$RUN" /v1/products \
    -d "name=QR Cardápio — QR Menu" \
    -d "description=Cardápio digital com QR Code permanente, publicação instantânea e tradução em português, inglês e espanhol." \
    -d "metadata[app]=qrcardapio" -d "metadata[offer]=menu" -d "metadata[catalog_version]=1" "${IMAGE[@]}")
  put product "$(need .id "$product")"; save
  echo "product created" >&2
fi

for entry in "${CYCLES[@]}"; do
  IFS=: read -r cycle months amount <<<"$entry"
  if ! have "price_$cycle"; then
    price=$(call "qrc-setup-$MODE-price-$cycle-$RUN" /v1/prices \
      -d "product=$(get product)" -d "currency=brl" -d "unit_amount=$amount" \
      -d "recurring[interval]=month" -d "recurring[interval_count]=$months" \
      -d "nickname=QR Menu ($cycle)" -d "lookup_key=qrcardapio_menu_v1_$cycle" \
      -d "metadata[app]=qrcardapio" -d "metadata[offer]=menu" -d "metadata[cycle]=$cycle" \
      -d "metadata[catalog_version]=1" -d "metadata[amount_centavos]=$amount")
    put "price_$cycle" "$(need .id "$price")"; put "amount_$cycle" "$amount"; save
    echo "price $cycle created" >&2
  fi
  if ! have "link_url_$cycle"; then
    link=$(call "qrc-setup-$MODE-link-$cycle-$RUN" /v1/payment_links \
      -d "line_items[0][price]=$(get "price_$cycle")" -d "line_items[0][quantity]=1" \
      -d "after_completion[type]=redirect" \
      -d "after_completion[redirect][url]=$SITE/dashboard/billing?stripe=success&session_id={CHECKOUT_SESSION_ID}" \
      -d "payment_method_types[0]=card" -d "billing_address_collection=auto" \
      -d "allow_promotion_codes=false" \
      -d "custom_text[submit][message]=Renovação automática. Cancele quando quiser em Assinatura, no painel do QR Cardápio." \
      -d "metadata[app]=qrcardapio" -d "metadata[offer]=menu" -d "metadata[cycle]=$cycle" \
      -d "subscription_data[metadata][app]=qrcardapio" -d "subscription_data[metadata][offer]=menu" \
      -d "subscription_data[metadata][cycle]=$cycle" -d "subscription_data[metadata][catalog_version]=1" \
      -d "subscription_data[description]=QR Cardápio — QR Menu ($cycle)")
    put "link_$cycle" "$(need .id "$link")"; put "link_url_$cycle" "$(need .url "$link")"; save
    echo "payment link $cycle created" >&2
  fi
done

if ! have portal_configuration || ! have portal_login_url; then
  portal=$(call "qrc-setup-$MODE-portal-$RUN" /v1/billing_portal/configurations \
    -d "business_profile[headline]=Gerencie sua assinatura do QR Cardápio" \
    -d "business_profile[privacy_policy_url]=$LEGAL/privacidade" \
    -d "business_profile[terms_of_service_url]=$LEGAL/termos" \
    -d "default_return_url=$SITE/dashboard/billing" \
    -d "features[subscription_cancel][enabled]=true" \
    -d "features[subscription_cancel][mode]=at_period_end" \
    -d "features[subscription_cancel][proration_behavior]=none" \
    -d "features[payment_method_update][enabled]=true" \
    -d "features[invoice_history][enabled]=true" \
    -d "features[customer_update][enabled]=false" \
    -d "features[subscription_update][enabled]=false" \
    -d "login_page[enabled]=true" \
    -d "metadata[app]=qrcardapio")
  put portal_configuration "$(need .id "$portal")"; put portal_login_url "$(need .login_page.url "$portal")"; save
  echo "portal configuration and login page created" >&2
fi

EVENTS=(checkout.session.completed checkout.session.async_payment_succeeded checkout.session.async_payment_failed
        checkout.session.expired customer.subscription.created customer.subscription.updated
        customer.subscription.deleted invoice.paid invoice.payment_failed invoice_payment.paid
        charge.refunded charge.dispute.created charge.dispute.closed)
EVENT_ARGS=(); n=0
for event in "${EVENTS[@]}"; do EVENT_ARGS+=(-d "enabled_events[$n]=$event"); n=$((n + 1)); done
if [[ $SITE == https://* ]] && ! have webhook_endpoint; then
  mkdir -p "$SECRET_DIR"; chmod 700 "$SECRET_DIR"
  umask 077
  endpoint=$(call "qrc-setup-$MODE-webhook-$RUN" /v1/webhook_endpoints \
    -d "url=$SITE/webhooks/stripe" -d "api_version=$API_VERSION" \
    -d "description=qrcardapio.com.br assinaturas (QR Menu)" \
    "${EVENT_ARGS[@]}" -d "metadata[app]=qrcardapio")
  put webhook_endpoint "$(need .id "$endpoint")"
  secret=$(jq -r '.secret // empty' <<<"$endpoint")
  if [ -n "$secret" ]; then printf '%s' "$secret" > "$SECRET_DIR/stripe-webhook-secret.$MODE"; fi
  unset endpoint secret
  put webhook_events "v1"; save
  echo "webhook endpoint created; secret in $SECRET_DIR/stripe-webhook-secret.$MODE" >&2
fi
save
cat "$FILE"
