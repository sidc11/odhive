-- Odoo 19.0: `ir_config_parameter.value` is required, payment providers
-- have a `state`, bank accounts an `acc_number`.
CREATE TABLE ir_config_parameter (
    id serial PRIMARY KEY,
    key varchar NOT NULL,
    value text NOT NULL,
    create_uid integer,
    create_date timestamp without time zone,
    write_uid integer,
    write_date timestamp without time zone,
    CONSTRAINT ir_config_parameter_key_uniq UNIQUE (key)
);
CREATE TABLE payment_provider (
    id serial PRIMARY KEY,
    name jsonb NOT NULL,
    code varchar NOT NULL,
    state varchar NOT NULL,
    is_published boolean,
    company_id integer NOT NULL
);
CREATE TABLE res_partner_bank (
    id serial PRIMARY KEY,
    active boolean,
    acc_number varchar NOT NULL,
    sanitized_acc_number varchar,
    acc_holder_name varchar,
    partner_id integer NOT NULL REFERENCES res_partner (id) ON DELETE CASCADE,
    bank_id integer,
    allow_out_payment boolean,
    sequence integer,
    company_id integer,
    CONSTRAINT res_partner_bank_unique_number UNIQUE (sanitized_acc_number, partner_id)
);
INSERT INTO payment_provider (name, code, state, is_published, company_id) VALUES
    ('{"en_US": "Stripe"}', 'stripe', 'enabled', true, 1),
    ('{"en_US": "Adyen"}', 'adyen', 'test', false, 1),
    ('{"en_US": "PayPal"}', 'paypal', 'disabled', false, 1);
INSERT INTO res_partner_bank (active, acc_number, sanitized_acc_number, partner_id, sequence) VALUES
    (true, 'BE71 0961 2345 6769', 'BE71096123456769', 1, 10),
    (true, 'BE68 5390 0754 7034', 'BE68539007547034', 4, 10),
    (false, 'GB29 NWBK 6016 1331 9268 19', 'GB29NWBK60161331926819', 6, 10);
