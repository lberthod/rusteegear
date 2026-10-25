use super::*;

impl Physics {
    /// Avance la simulation de `dt` et recopie les poses des corps dynamiques
    /// **et** kinématiques (Sprint 103b). `pipeline.step` déplace un corps
    /// kinématique vers la translation programmée par `control_kinematic` via
    /// `set_next_kinematic_translation` — la recopie ci-dessous ne fait que
    /// refléter ce résultat dans `transform`, comme pour un corps dynamique.
    /// Sprint 125 : ajoute la vitesse de chaque zone de vent (`SceneObject::wind`,
    /// `trigger: true`) aux corps dynamiques dont l'AABB la touche, avant l'intégration
    /// de ce pas — un corps qui quitte la zone n'est plus poussé dès le pas suivant
    /// (pas de vitesse résiduelle stockée), et un corps traversé par deux zones cumule
    /// les deux forces.
    fn apply_wind_zones(&mut self, dt: f32, scene: &Scene) {
        let zones: Vec<(Vec3, usize)> = scene
            .objects
            .iter()
            .enumerate()
            .filter(|(_, o)| o.trigger && o.visible)
            .filter_map(|(i, o)| o.wind.map(|w| (w, i)))
            .collect();
        if zones.is_empty() {
            return;
        }
        for &(i, handle) in &self.dynamic {
            let Some(body_obj) = scene.objects.get(i) else {
                continue;
            };
            let mut push = Vec3::ZERO;
            for &(wind, zi) in &zones {
                if zi == i {
                    continue;
                }
                if let Some(zone_obj) = scene.objects.get(zi)
                    && scene.world_aabb_intersects(body_obj, zone_obj)
                {
                    push += wind;
                }
            }
            if push == Vec3::ZERO {
                continue;
            }
            if let Some(body) = self.bodies.get_mut(handle) {
                let v = body.linvel();
                body.set_linvel(v + push * dt, true);
            }
        }
    }

    /// Relève les paires d'objets **entrées** en contact solide pendant ce pas
    /// (absentes de `touching` au pas précédent) dans `hits`, cf. `take_hits`.
    /// Vitesse d'impact = norme de la vitesse relative des deux corps avant le pas
    /// (`pre_vel` ; un corps non dynamique compte pour immobile). Les capteurs
    /// (`trigger`) n'y figurent pas : rapier les range dans les paires
    /// d'intersection, pas de contact.
    fn collect_hits(&mut self, pre_vel: &[(usize, Vec3)]) {
        /// Plafond de `hits` si personne ne les lit (scène sans boucle de scripts) :
        /// les plus anciens sont jetés plutôt que de croître sans fin.
        const MAX_PENDING_HITS: usize = 512;
        let vel = |i: usize| {
            pre_vel
                .iter()
                .find(|&&(j, _)| j == i)
                .map_or(Vec3::ZERO, |&(_, v)| v)
        };
        let mut now = std::collections::HashSet::with_capacity(self.touching.len());
        for pair in self.narrow.contact_pairs() {
            if !pair.has_any_active_contact() {
                continue;
            }
            let (Some(&a), Some(&b)) = (
                self.collider_owner.get(&pair.collider1),
                self.collider_owner.get(&pair.collider2),
            ) else {
                continue;
            };
            if a == b {
                continue;
            }
            let key = (a.min(b), a.max(b));
            if now.insert(key) && !self.touching.contains(&key) {
                // Composante **normale** seulement : une bille qui roule le long
                // d'un tube a une forte vitesse tangentielle sans le frapper.
                let rel = vel(a) - vel(b);
                let speed = pair
                    .manifolds
                    .iter()
                    .find(|m| !m.data.solver_contacts.is_empty())
                    .map_or(rel.length(), |m| {
                        let n = m.data.normal;
                        rel.dot(Vec3::new(n.x, n.y, n.z)).abs()
                    });
                self.hits.push((key.0, key.1, speed));
            }
        }
        self.touching = now;
        if self.hits.len() > MAX_PENDING_HITS {
            let excess = self.hits.len() - MAX_PENDING_HITS;
            self.hits.drain(..excess);
        }
    }

    pub fn step(&mut self, dt: f32, scene: &mut Scene) {
        self.invalidate_query_cache();
        self.integration.dt = dt.clamp(1.0 / 240.0, 1.0 / 20.0);
        self.apply_wind_zones(dt, scene);
        // Vitesses **avant** le pas, pour la force d'impact des débuts de contact :
        // après, le solveur a déjà absorbé le choc (bille arrêtée net sur le tube).
        let pre_vel: Vec<(usize, Vec3)> = if self.track_hits {
            self.dynamic
                .iter()
                .filter_map(|&(i, h)| {
                    let v = self.bodies.get(h)?.linvel();
                    Some((i, Vec3::new(v.x, v.y, v.z)))
                })
                .collect()
        } else {
            Vec::new()
        };
        self.pipeline.step(
            self.gravity,
            &self.integration,
            &mut self.islands,
            &mut self.broad,
            &mut self.narrow,
            &mut self.bodies,
            &mut self.colliders,
            &mut self.impulse,
            &mut self.multibody,
            &mut self.ccd,
            &(),
            &(),
        );
        if self.track_hits {
            self.collect_hits(&pre_vel);
        }

        for &(i, handle) in &self.dynamic {
            if let (Some(body), Some(obj)) = (self.bodies.get(handle), scene.objects.get_mut(i)) {
                let t = body.translation();
                obj.transform.position = Vec3::new(t.x, t.y, t.z);
                let r = body.rotation();
                obj.transform.rotation = Quat::from_xyzw(r.x, r.y, r.z, r.w);
            }
        }
        for &(i, handle, _) in &self.kinematic {
            if let (Some(body), Some(obj)) = (self.bodies.get(handle), scene.objects.get_mut(i)) {
                let t = body.translation();
                obj.transform.position = Vec3::new(t.x, t.y, t.z);
                let r = body.rotation();
                obj.transform.rotation = Quat::from_xyzw(r.x, r.y, r.z, r.w);
            }
        }
    }
}
