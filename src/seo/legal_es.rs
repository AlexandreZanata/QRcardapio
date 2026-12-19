use super::{LegalContent, LegalPageId, LegalSection};

pub fn get(id: LegalPageId) -> &'static LegalContent {
    match id {
        LegalPageId::Terms => &TERMS,
        LegalPageId::Privacy => &PRIVACY,
    }
}

const TERMS: LegalContent = LegalContent {
    id: LegalPageId::Terms,
    title: "Términos de Uso de QR Cardápio",
    meta_title: "Términos de Uso de QR Cardápio y Suscripción | QR Cardápio",
    meta_description: "Consulta los términos de uso de QR Cardápio: suscripción QR Menu, pagos con Stripe, cancelación, derecho de arrepentimiento y responsabilidades del establecimiento.",
    updated_label: "Última actualización: 18 de diciembre de 2026",
    intro: "Estos Términos de Uso regulan el acceso al sitio y a la plataforma QR Cardápio, incluida la contratación de la suscripción del módulo QR Menu. Al crear una cuenta o usar el servicio, aceptas las condiciones siguientes.",
    sections: &[
        LegalSection {
            heading: "1. Quién ofrece el servicio",
            paragraphs: &[
                "QR Cardápio es un servicio de Zaflas, una empresa brasileña. Los cargos en la tarjeta aparecen en el estado de cuenta como ZAFLAS.",
                "El servicio permite que los establecimientos gastronómicos creen, publiquen y actualicen menús digitales accedidos mediante un código QR.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "2. Cuenta y responsabilidades del establecimiento",
            paragraphs: &[
                "Al crear una cuenta, declaras contar con autorización para representar al establecimiento registrado. Eres responsable de mantener tus credenciales de acceso en secreto y de toda la actividad realizada en la cuenta.",
                "El establecimiento es responsable del contenido que publica, incluidos precios, descripciones, información sobre alérgenos y fotos, y debe garantizar que esos datos sean verdaderos, completos y cumplan con la legislación aplicable.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "3. Suscripción, renovación y precios",
            paragraphs: &[
                "La suscripción de QR Menu se renueva automáticamente en cada ciclo elegido al contratar: mensual, semestral o anual.",
                "Los precios vigentes se muestran en la página de planes antes de la compra. El precio contratado se mantiene durante el ciclo pagado.",
            ],
            bullets: &[
                "El ciclo mensual, semestral o anual se elige en el momento de la compra.",
                "Los precios actuales están visibles en la página de planes antes de contratar.",
                "El precio contratado no cambia durante el período ya pagado.",
            ],
        },
        LegalSection {
            heading: "4. Pago mediante Stripe",
            paragraphs: &[
                "Los pagos son procesados por Stripe. Los datos de la tarjeta se envían directamente a Stripe y nunca llegan a los servidores de QR Cardápio; recibimos solo identificadores de pago y el estado de la transacción.",
                "Los cargos en la tarjeta aparecen en el estado de cuenta como ZAFLAS.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "5. Cancelación",
            paragraphs: &[
                "Puedes cancelar la suscripción en cualquier momento desde el panel, en Suscripción → Gestionar suscripción. Esa opción abre el portal seguro de Stripe.",
                "Después de la cancelación, el acceso continúa disponible hasta el final del período ya pagado. No hay cargo por cancelación.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "6. Derecho de arrepentimiento",
            paragraphs: &[
                "De acuerdo con el artículo 49 del Código de Defensa del Consumidor de Brasil, puedes desistir de la primera compra dentro de los 7 días posteriores a la contratación y solicitar el reembolso total.",
                "El reembolso total se puede solicitar a través del canal de soporte indicado en el recibo de pago de Stripe.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "7. Pago rechazado",
            paragraphs: &[
                "Cuando un cobro falla, Stripe realiza nuevos intentos de cobro. Mientras la suscripción esté pendiente de pago, se bloquean nuevas publicaciones del menú.",
                "Los menús ya publicados siguen disponibles en línea.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "8. Contacto",
            paragraphs: &[
                "Para consultas sobre la suscripción, cancelación, reembolsos o estos términos, utiliza la dirección de soporte que aparece en el recibo de pago enviado por Stripe.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "9. Actualizaciones de estos términos",
            paragraphs: &[
                "Estos términos pueden actualizarse para reflejar cambios en el servicio o en la legislación. La fecha de última actualización aparece al inicio de esta página.",
            ],
            bullets: &[],
        },
    ],
};

const PRIVACY: LegalContent = LegalContent {
    id: LegalPageId::Privacy,
    title: "Política de Privacidad de QR Cardápio",
    meta_title: "Política de Privacidad y LGPD de QR Cardápio | QR Cardápio",
    meta_description: "Conoce cómo QR Cardápio trata los datos personales según la LGPD: cuenta, cookies necesarias, pagos con Stripe, compartición y derechos del titular.",
    updated_label: "Última actualización: 18 de diciembre de 2026",
    intro: "Esta Política de Privacidad explica cómo QR Cardápio, servicio de Zaflas, trata los datos personales conforme a la Ley General de Protección de Datos de Brasil (LGPD).",
    sections: &[
        LegalSection {
            heading: "1. Quiénes somos y alcance",
            paragraphs: &[
                "QR Cardápio es un servicio de Zaflas, una empresa brasileña. A los efectos de esta política, Zaflas actúa como responsable del tratamiento de los datos personales recopilados en la plataforma, salvo en los casos de módulos de pedidos descritos abajo.",
                "Cuando un establecimiento utiliza módulos de pedidos, el establecimiento es el responsable del tratamiento de los datos personales de sus clientes y Zaflas actúa como encargado.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "2. Datos recopilados",
            paragraphs: &[
                "Recopilamos solo los datos necesarios para operar la cuenta y publicar el menú:",
            ],
            bullets: &[
                "Datos de la cuenta: nombre, correo electrónico, contraseña almacenada solo como hash Argon2id y, cuando se elige de forma opcional, inicio de sesión con Google.",
                "Datos del establecimiento y del menú: información registrada por el propietario, incluidas categorías, productos, precios, descripciones y fotos, que se vuelve pública al publicar el menú.",
                "Identificadores de cobro de Stripe: QR Cardápio recibe solo identificadores de pago y el estado de la transacción, nunca los datos de la tarjeta.",
                "Registros técnicos: dirección IP utilizada para seguridad y limitación de tasa de solicitudes.",
            ],
        },
        LegalSection {
            heading: "3. Cookies",
            paragraphs: &[
                "Usamos solo cookies estrictamente necesarias para el funcionamiento del servicio: sesión, protección CSRF y preferencia de idioma.",
                "No utilizamos cookies de publicidad ni de rastreo.",
                "Los menús públicos no establecen cookies ni recopilan datos personales de los visitantes que consultan el menú mediante el código QR.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "4. Finalidades y bases legales",
            paragraphs: &[
                "Tratamos datos personales con base en las siguientes finalidades y bases legales previstas en la LGPD:",
            ],
            bullets: &[
                "Ejecución de contrato: crear y mantener la cuenta, operar el menú, procesar la suscripción y brindar soporte.",
                "Obligación legal: conservar registros financieros y fiscales exigidos por la legislación.",
                "Interés legítimo: proteger la seguridad de la plataforma y de las cuentas, prevenir abusos y aplicar límites de tasa.",
            ],
        },
        LegalSection {
            heading: "5. Pagos",
            paragraphs: &[
                "Los pagos de la suscripción son procesados por Stripe. Los datos de la tarjeta nunca llegan a los servidores de QR Cardápio; recibimos solo identificadores de pago y el estado de la transacción. Los cargos aparecen en el estado de cuenta de la tarjeta como ZAFLAS.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "6. Compartición y encargados",
            paragraphs: &[
                "Compartimos datos solo con proveedores necesarios para prestar el servicio, que actúan como encargados:",
            ],
            bullets: &[
                "Stripe: procesamiento de pagos y cobros de la suscripción.",
                "Proveedores de alojamiento y CDN (Cloudflare): alojamiento y entrega de la aplicación y de las páginas públicas.",
                "Google: solo cuando el usuario elige iniciar sesión con Google.",
            ],
        },
        LegalSection {
            heading: "7. Transferencias internacionales",
            paragraphs: &[
                "Pueden producirse transferencias internacionales de datos a través de los proveedores de pago, alojamiento, CDN e inicio de sesión indicados arriba, cuando sea necesario para operar el servicio.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "8. Derechos del titular",
            paragraphs: &[
                "Conforme a la LGPD, puedes solicitar en cualquier momento los derechos siguientes. Para ejercerlos, contáctanos por el canal de soporte indicado en el recibo de pago de Stripe.",
            ],
            bullets: &[
                "Acceso a los datos personales que mantenemos sobre ti.",
                "Corrección de datos incompletos, inexactos o desactualizados.",
                "Eliminación de los datos, respetando las obligaciones legales de conservación.",
                "Portabilidad de los datos, conforme a la legislación aplicable.",
                "Información sobre la compartición de datos con terceros.",
            ],
        },
        LegalSection {
            heading: "9. Conservación y contacto",
            paragraphs: &[
                "Los datos se conservan mientras la cuenta esté activa. Después del cierre, pueden conservarse durante el plazo necesario para cumplir obligaciones legales, en especial los registros financieros.",
                "Para consultas sobre privacidad o para ejercer tus derechos, utiliza la dirección de soporte que aparece en el recibo de pago enviado por Stripe.",
            ],
            bullets: &[],
        },
    ],
};
